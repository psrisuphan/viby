import {
  Disc,
  Info,
  ListPlus,
  Mic2,
  Music,
  Play,
  Search,
  X,
} from "lucide-react";
import { useEffect, useId, useMemo, useRef, useState } from "react";
import { useUiStore } from "../../app/state/uiStore";
import {
  addToQueue,
  addToQueueNext,
  addTracksToQueue,
  addTracksToQueueNext,
  getAlbumTracks,
  playAlbum,
  playTrack,
  searchLibrary,
} from "../../infrastructure/ipc/tauri";
import AccessibleDialog from "../../shared/components/AccessibleDialog";
import ContextMenu, {
  type ContextMenuItem,
} from "../../shared/components/ContextMenu";
import CustomScrollbar from "../../shared/components/CustomScrollbar";
import {
  type ContextMenuAnchor,
  getKeyboardContextMenuAnchor,
} from "../../shared/components/menuKeyboard";
import { useArtwork } from "../../shared/hooks/useArtwork";
import type { Album, Artist, SearchResults, Track } from "../../shared/types";
import { runActionWithFeedback } from "../../shared/utils/actionFeedback";
import AlbumInfoModal from "../library/AlbumInfoModal";
import { findTrackAlbum } from "../library/findTrackAlbum";
import { useLibraryStore } from "../library/libraryStore";
import TrackMetadataModal from "../library/TrackMetadataModal";
import AddToPlaylistModal from "../playlist/AddToPlaylistModal";
import "./SearchModal.css";

type SearchMenuTarget =
  { type: "track"; item: Track } | { type: "album"; item: Album };

type SearchSection = "songs" | "albums" | "artists";

/** One row the arrow keys can reach, in display order. */
type SearchOption =
  | { type: "track"; key: string; item: Track }
  | { type: "album"; key: string; item: Album }
  | { type: "artist"; key: string; item: Artist }
  | { type: "showAll"; key: string; section: SearchSection; total: number };

const SECTION_LIMITS: Record<SearchSection, number> = {
  songs: 5,
  albums: 3,
  artists: 3,
};
const SECTION_TITLES: Record<SearchSection, string> = {
  songs: "Songs",
  albums: "Albums",
  artists: "Artists",
};

function buildSections(
  { tracks, albums, artists }: SearchResults,
  expanded: ReadonlySet<SearchSection>,
) {
  const rows: Record<SearchSection, SearchOption[]> = {
    songs: tracks.map((item) => ({
      type: "track",
      key: `track-${item.id}`,
      item,
    })),
    albums: albums.map((item) => ({
      type: "album",
      key: `album-${item.name}-${item.artist}`,
      item,
    })),
    artists: artists.map((item) => ({
      type: "artist",
      key: `artist-${item.name}`,
      item,
    })),
  };
  let firstIndex = 0;
  return (["songs", "albums", "artists"] as const).flatMap((section) => {
    const all = rows[section];
    if (all.length === 0) return [];
    const options =
      expanded.has(section) || all.length <= SECTION_LIMITS[section]
        ? all
        : [
            ...all.slice(0, SECTION_LIMITS[section]),
            {
              type: "showAll" as const,
              key: `show-all-${section}`,
              section,
              total: all.length,
            },
          ];
    const start = firstIndex;
    firstIndex += options.length;
    return [{ section, options, start }];
  });
}

interface SearchRowProps {
  id: string;
  isActive: boolean;
  onActivate: () => void;
  onPointAt: (event: React.MouseEvent) => void;
  onContextMenu?: (event: React.MouseEvent) => void;
}

/** Focus stays in the search input, so rows are options and not tab stops. */
function SearchRow({
  id,
  isActive,
  onActivate,
  onPointAt,
  onContextMenu,
  className = "",
  label,
  children,
}: SearchRowProps & {
  className?: string;
  label: string;
  children: React.ReactNode;
}) {
  return (
    <button
      type="button"
      id={id}
      role="option"
      aria-selected={isActive}
      aria-label={label}
      tabIndex={-1}
      className={`search-item ${className}${isActive ? " is-active" : ""}`}
      onMouseDown={(event) => event.preventDefault()}
      onMouseMove={onPointAt}
      onClick={onActivate}
      onContextMenu={onContextMenu}
    >
      {children}
    </button>
  );
}

function SearchRowContent({
  artworkTrackId,
  placeholder,
  title,
  subtitle,
  isRound = false,
  isPlayable = false,
}: {
  artworkTrackId: string | null;
  placeholder: React.ReactNode;
  title: string;
  subtitle: string;
  isRound?: boolean;
  isPlayable?: boolean;
}) {
  const { artworkUrl } = useArtwork(artworkTrackId, { size: 128 });

  return (
    <>
      <span
        className={`search-item-artwork-container${isRound ? " search-item-artwork-container--round" : ""}`}
      >
        {artworkUrl ? (
          <img src={artworkUrl} alt="" className="search-item-artwork" />
        ) : (
          <span className="search-item-artwork-placeholder">{placeholder}</span>
        )}
        {isPlayable && (
          <span className="search-item-play" aria-hidden="true">
            <Play
              size={14}
              fill="currentColor"
              style={{ marginLeft: "1.5px" }}
            />
          </span>
        )}
      </span>
      <span className="search-item-info">
        <span className="search-item-title truncate">{title}</span>
        <span className="search-item-subtitle truncate">{subtitle}</span>
      </span>
    </>
  );
}

export default function SearchModal() {
  const setSearchOpen = useUiStore((s) => s.setSearchOpen);
  const setActiveSection = useUiStore((s) => s.setActiveSection);
  const setActiveLibraryView = useUiStore((s) => s.setActiveLibraryView);
  const setSelectedAlbum = useUiStore((s) => s.setSelectedAlbum);
  const setSelectedArtist = useUiStore((s) => s.setSelectedArtist);
  const inputRef = useRef<HTMLInputElement>(null);
  const resultsRef = useRef<HTMLDivElement>(null);
  const albums = useLibraryStore((s) => s.albums);
  const artistArtworkIds = useMemo(() => {
    const ids = new Map<string, string>();
    for (const album of albums) {
      if (album.artwork_track_id && !ids.has(album.artist)) {
        ids.set(album.artist, album.artwork_track_id);
      }
    }
    return ids;
  }, [albums]);

  const [query, setQuery] = useState("");
  const searchQuery = query.trim();
  const [response, setResponse] = useState<{
    query: string;
    results: SearchResults;
  } | null>(null);
  const [activeIndex, setActiveIndex] = useState(0);
  const [expanded, setExpanded] = useState<ReadonlySet<SearchSection>>(
    new Set(),
  );
  const [isSearching, setIsSearching] = useState(false);
  const [searchError, setSearchError] = useState<string | null>(null);
  const [searchRetryNonce, setSearchRetryNonce] = useState(0);

  const [contextMenu, setContextMenu] = useState<
    (ContextMenuAnchor & SearchMenuTarget) | null
  >(null);
  const [selectedTrackForPlaylist, setSelectedTrackForPlaylist] =
    useState<Track | null>(null);
  const [metadataTrack, setMetadataTrack] = useState<Track | null>(null);
  const [infoAlbum, setInfoAlbum] = useState<Album | null>(null);

  const openContextMenu = (
    target: SearchMenuTarget,
    anchor: ContextMenuAnchor,
  ) => {
    anchor.returnFocusTo.focus({ preventScroll: true });
    setContextMenu({ ...target, ...anchor });
  };

  const listboxId = useId();
  const optionId = (index: number) => `${listboxId}-option-${index}`;
  const sections = useMemo(
    () => (response ? buildSections(response.results, expanded) : []),
    [response, expanded],
  );
  const options = useMemo(
    () => sections.flatMap((section) => section.options),
    [sections],
  );
  const activeOption = options[activeIndex];
  // Previous results stay on screen while a new query loads, but the keyboard
  // must not act on them.
  const isCurrent = !isSearching && response?.query === searchQuery;

  const handleOptionContextMenu = (
    event: React.MouseEvent,
    option: SearchOption,
  ) => {
    if (option.type !== "track" && option.type !== "album") return;
    event.preventDefault();
    if (!inputRef.current) return;
    openContextMenu(option, {
      returnFocusTo: inputRef.current,
      x: event.clientX,
      y: event.clientY,
    });
  };

  const getTrackContextMenuItems = (track: Track): ContextMenuItem[] => [
    {
      label: "Play",
      icon: <Play size={14} />,
      onClick: () => {
        void handlePlaySong(track.id);
        setContextMenu(null);
      },
    },
    {
      label: "Add to Queue",
      icon: <ListPlus size={14} />,
      onClick: () => {
        void runActionWithFeedback(() => addToQueue(track.id), {
          failureMessage: `Couldn't add "${track.title}" to the queue.`,
          successMessage: `Added "${track.title}" to queue`,
        });
        setContextMenu(null);
      },
    },
    {
      label: "Play Next",
      icon: <ListPlus size={14} />,
      onClick: () => {
        void runActionWithFeedback(() => addToQueueNext(track.id), {
          failureMessage: `Couldn't play "${track.title}" next.`,
          successMessage: `Queued "${track.title}" to play next`,
        });
        setContextMenu(null);
      },
    },
    {
      label: "Add to Playlist...",
      icon: <ListPlus size={14} />,
      onClick: () => {
        setSelectedTrackForPlaylist(track);
        setContextMenu(null);
      },
    },
    {
      label: "Go to Album",
      icon: <Disc size={14} />,
      onClick: () => {
        const album = findTrackAlbum(albums, track);
        if (album) handleAlbumClick(album);
        setContextMenu(null);
      },
    },
    {
      label: "Song Info",
      icon: <Info size={14} />,
      onClick: () => {
        setMetadataTrack(track);
        setContextMenu(null);
      },
    },
  ];

  const getAlbumContextMenuItems = (album: Album): ContextMenuItem[] => [
    {
      label: "Play",
      icon: <Play size={14} />,
      onClick: () => {
        void runActionWithFeedback(
          async () => {
            await playAlbum(album.name, album.artist, false);
            setContextMenu(null);
          },
          { failureMessage: `Couldn't play album "${album.name}".` },
        );
      },
    },
    {
      label: "Add to Queue",
      icon: <ListPlus size={14} />,
      onClick: () => {
        void runActionWithFeedback(
          async () => {
            const tracks = await getAlbumTracks(album.name, album.artist);
            if (tracks.length > 0)
              await addTracksToQueue(tracks.map(({ id }) => id));
            setContextMenu(null);
            return tracks.length;
          },
          {
            failureMessage: `Couldn't add album "${album.name}" to the queue.`,
            successMessage: (count) =>
              count > 0 ? `Added album "${album.name}" to queue` : "",
          },
        );
      },
    },
    {
      label: "Play Next",
      icon: <ListPlus size={14} />,
      onClick: () => {
        void runActionWithFeedback(
          async () => {
            const tracks = await getAlbumTracks(album.name, album.artist);
            if (tracks.length > 0)
              await addTracksToQueueNext(tracks.map(({ id }) => id));
            setContextMenu(null);
            return tracks.length;
          },
          {
            failureMessage: `Couldn't play album "${album.name}" next.`,
            successMessage: (count) =>
              count > 0 ? `Queued album "${album.name}" to play next` : "",
          },
        );
      },
    },
    {
      label: "Album Info",
      icon: <Info size={14} />,
      onClick: () => {
        setInfoAlbum(album);
        setContextMenu(null);
      },
    },
  ];

  useEffect(() => {
    // Focus input on mount
    inputRef.current?.focus();
  }, []);

  // biome-ignore lint/correctness/useExhaustiveDependencies: searchRetryNonce intentionally re-runs the search effect on retry
  useEffect(() => {
    setSearchError(null);
    if (!searchQuery) {
      setResponse(null);
      setIsSearching(false);
      return;
    }

    let cancelled = false;
    setIsSearching(true);
    const timer = setTimeout(async () => {
      try {
        const results = await searchLibrary(searchQuery);
        if (cancelled) return;
        setResponse({ query: searchQuery, results });
        setActiveIndex(0);
        setExpanded(new Set());
        if (resultsRef.current) resultsRef.current.scrollTop = 0;
      } catch (e) {
        if (!cancelled) {
          console.error("Search failed:", e);
          setResponse(null);
          setSearchError(`Search failed for "${searchQuery}".`);
        }
      } finally {
        if (!cancelled) setIsSearching(false);
      }
    }, 300); // 300ms debounce

    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [searchQuery, searchRetryNonce]);

  const handlePlaySong = (trackId: string) =>
    runActionWithFeedback(
      async () => {
        await playTrack(trackId);
        setSearchOpen(false);
      },
      { failureMessage: "Couldn't start playback from search." },
    );

  const handleAlbumClick = (album: Album) => {
    setActiveSection("library");
    setActiveLibraryView("albums");
    setSelectedAlbum(album);
    setSearchOpen(false);
  };

  const handleArtistClick = (artist: Artist) => {
    setActiveSection("library");
    setActiveLibraryView("artists");
    setSelectedArtist(artist);
    setSearchOpen(false);
  };

  const isActivatingRef = useRef(false);
  const activateOption = async (option: SearchOption, index: number) => {
    // A double-click or a repeated Enter must not start the song twice.
    if (isActivatingRef.current) return;
    switch (option.type) {
      case "track":
        isActivatingRef.current = true;
        await handlePlaySong(option.item.id);
        isActivatingRef.current = false;
        break;
      case "album":
        handleAlbumClick(option.item);
        break;
      case "artist":
        handleArtistClick(option.item);
        break;
      case "showAll":
        setExpanded((current) => new Set(current).add(option.section));
        // The first revealed row takes the place of this one.
        setActiveIndex(index);
        break;
    }
  };

  // Rows scrolling under a resting pointer also fire mouse events. Only real
  // movement may take the active option away from the keyboard.
  const pointerRef = useRef<{ x: number; y: number } | null>(null);
  const pointAt = ({ screenX, screenY }: React.MouseEvent, index: number) => {
    const last = pointerRef.current;
    pointerRef.current = { x: screenX, y: screenY };
    if (last && (last.x !== screenX || last.y !== screenY))
      setActiveIndex(index);
  };

  const moveActive = (index: number) => {
    setActiveIndex(index);
    if (index === 0 && resultsRef.current) {
      // Bring the section heading back too.
      resultsRef.current.scrollTop = 0;
      return;
    }
    document
      .getElementById(optionId(index))
      ?.scrollIntoView({ block: "nearest" });
  };

  const handleInputKeyDown = (event: React.KeyboardEvent<HTMLInputElement>) => {
    // WebKit reports the Enter that commits a composition as keyCode 229
    // after isComposing has already been reset.
    if (event.nativeEvent.isComposing || event.keyCode === 229) return;

    if (activeOption?.type === "track" || activeOption?.type === "album") {
      const anchor = getKeyboardContextMenuAnchor(event);
      if (anchor) {
        const rect = document
          .getElementById(optionId(activeIndex))
          ?.getBoundingClientRect();
        openContextMenu(activeOption, {
          ...anchor,
          x: rect?.left ?? anchor.x,
          y: rect?.bottom ?? anchor.y,
        });
        return;
      }
    }

    if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey)
      return;
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      if (options.length === 0) return;
      const step = event.key === "ArrowDown" ? 1 : -1;
      moveActive((activeIndex + step + options.length) % options.length);
    } else if (event.key === "Enter") {
      event.preventDefault();
      if (isCurrent && activeOption && !event.repeat)
        void activateOption(activeOption, activeIndex);
    }
  };

  const renderOption = (option: SearchOption, index: number) => {
    const props: SearchRowProps = {
      id: optionId(index),
      isActive: index === activeIndex,
      onActivate: () => void activateOption(option, index),
      onPointAt: (event) => pointAt(event, index),
      onContextMenu: (event) => handleOptionContextMenu(event, option),
    };
    switch (option.type) {
      case "track": {
        const { id, title, artist, album } = option.item;
        return (
          <SearchRow
            key={option.key}
            {...props}
            label={`Play ${title}, ${artist}`}
          >
            <SearchRowContent
              artworkTrackId={id}
              placeholder={<Music size={16} />}
              title={title}
              subtitle={`${artist} • ${album}`}
              isPlayable
            />
          </SearchRow>
        );
      }
      case "album": {
        const { name, artist, track_count, artwork_track_id } = option.item;
        return (
          <SearchRow
            key={option.key}
            {...props}
            label={`Open album ${name}, ${artist}`}
          >
            <SearchRowContent
              artworkTrackId={artwork_track_id}
              placeholder={<Disc size={16} />}
              title={name}
              subtitle={`${artist} • ${track_count} tracks`}
            />
          </SearchRow>
        );
      }
      case "artist": {
        const { name, album_count, track_count } = option.item;
        return (
          <SearchRow key={option.key} {...props} label={`Open artist ${name}`}>
            <SearchRowContent
              artworkTrackId={artistArtworkIds.get(name) ?? null}
              placeholder={<Mic2 size={16} />}
              title={name}
              subtitle={`${album_count} albums • ${track_count} tracks`}
              isRound
            />
          </SearchRow>
        );
      }
      case "showAll": {
        const label = `Show all ${option.section} (${option.total})`;
        return (
          <SearchRow
            key={option.key}
            {...props}
            className="search-show-all"
            label={label}
          >
            {label}
          </SearchRow>
        );
      }
    }
  };

  return (
    <AccessibleDialog
      ariaLabel="Search songs, albums, and artists"
      overlayClassName="modal-overlay animate-fade-in"
      contentClassName="search-modal animate-scale-in glass-panel-heavy"
      onClose={() => setSearchOpen(false)}
    >
      <div className="search-header">
        <div className="search-field">
          <Search size={20} className="search-icon" />
          <input
            ref={inputRef}
            type="text"
            role="combobox"
            aria-autocomplete="list"
            aria-expanded={options.length > 0}
            aria-controls={options.length > 0 ? listboxId : undefined}
            aria-activedescendant={
              activeOption ? optionId(activeIndex) : undefined
            }
            autoComplete="off"
            spellCheck={false}
            onKeyDown={handleInputKeyDown}
            placeholder="Search all songs, albums, and artists…"
            aria-label="Search all songs, albums, and artists"
            className="search-input"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />
        </div>
        <button
          type="button"
          className="icon-btn"
          aria-label="Close search"
          onClick={() => setSearchOpen(false)}
        >
          <X size={20} />
        </button>
      </div>

      <div className="search-results-wrapper scrollbar-host">
        <div
          className="search-results"
          ref={resultsRef}
          aria-busy={isSearching}
        >
          {searchError ? (
            <div className="empty-state search-error" role="alert">
              <p>{searchError}</p>
              <button
                type="button"
                className="search-retry-btn"
                onClick={() => setSearchRetryNonce((nonce) => nonce + 1)}
              >
                Retry
              </button>
            </div>
          ) : !searchQuery ? (
            <div className="empty-state">
              <p>
                Search all songs, albums, and artists here. Press / in Songs,
                Albums, or Artists to filter that list.
              </p>
            </div>
          ) : !response ? (
            <div className="empty-state">
              <div className="spinner animate-spin"></div>
              <p>Searching...</p>
            </div>
          ) : options.length === 0 ? (
            <div className="empty-state">
              <p>No results found for "{response.query}"</p>
            </div>
          ) : (
            <div
              className="search-sections"
              id={listboxId}
              role="listbox"
              aria-label="Search results"
            >
              {sections.map(({ section, options, start }) => (
                // biome-ignore lint/a11y/useSemanticElements: a listbox may only group its options with role="group"
                <div
                  key={section}
                  className="search-section"
                  role="group"
                  aria-labelledby={`${listboxId}-${section}`}
                >
                  <h3 id={`${listboxId}-${section}`} role="presentation">
                    {SECTION_TITLES[section]}
                  </h3>
                  {options.map((option, index) =>
                    renderOption(option, start + index),
                  )}
                </div>
              ))}
            </div>
          )}
        </div>
        <CustomScrollbar scrollRef={resultsRef} />
      </div>
      {contextMenu && (
        <ContextMenu
          x={contextMenu.x}
          y={contextMenu.y}
          ariaLabel={
            contextMenu.type === "album" ? "Album actions" : "Song actions"
          }
          items={
            contextMenu.type === "track"
              ? getTrackContextMenuItems(contextMenu.item)
              : getAlbumContextMenuItems(contextMenu.item)
          }
          onClose={() => setContextMenu(null)}
          returnFocusTo={contextMenu.returnFocusTo}
        />
      )}

      {selectedTrackForPlaylist && (
        <AddToPlaylistModal
          track={selectedTrackForPlaylist}
          onClose={() => setSelectedTrackForPlaylist(null)}
        />
      )}

      {metadataTrack && (
        <TrackMetadataModal
          track={metadataTrack}
          onClose={() => setMetadataTrack(null)}
        />
      )}

      {infoAlbum && (
        <AlbumInfoModal album={infoAlbum} onClose={() => setInfoAlbum(null)} />
      )}
    </AccessibleDialog>
  );
}
