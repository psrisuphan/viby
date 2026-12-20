import {
  ChevronRight,
  Disc3,
  Info,
  ListMusic,
  ListPlus,
  Mic2,
  Music,
  Play,
  Search,
  Shuffle,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { getModifierLabel } from "../../app/lifecycle/shortcuts";
import { useUiStore } from "../../app/state/uiStore";
import {
  addToQueue,
  addToQueueNext,
  getRecentlyAddedTracks,
  getRecentlyPlayed,
  getTopArtistsPlayed,
  playTrack,
  playTracks as playTracksAtomic,
} from "../../infrastructure/ipc/tauri";
import ContextMenu, {
  type ContextMenuItem,
} from "../../shared/components/ContextMenu";
import CustomScrollbar from "../../shared/components/CustomScrollbar";
import ScrollArea from "../../shared/components/ScrollArea";
import { useArtwork } from "../../shared/hooks/useArtwork";
import { usePrefersReducedMotion } from "../../shared/hooks/usePrefersReducedMotion";
import { useHistoryRevisionStore } from "../../shared/state/historyRevisionStore";
import type { TopArtist, Track } from "../../shared/types";
import { runActionWithFeedback } from "../../shared/utils/actionFeedback";
import { randomIndex } from "../../shared/utils/randomize";
import AlbumGrid from "../library/AlbumGrid";
import { findTrackAlbum } from "../library/findTrackAlbum";
import { useLibraryStore } from "../library/libraryStore";
import TrackMetadataModal from "../library/TrackMetadataModal";
import { usePlayerStore } from "../playback/playerStore";
import AddToPlaylistModal from "../playlist/AddToPlaylistModal";
import { useSettingsStore } from "../settings/settingsStore";
import "./HomeView.css";

// ─── Sub-components ───────────────────────────────────────────────────────────

function AnimatedGreeting({
  text,
  reducedMotion,
}: {
  text: string;
  reducedMotion: boolean;
}) {
  const [typedText, setTypedText] = useState("");
  const [done, setDone] = useState(false);
  const message = text.includes("morning")
    ? "RISE & PLAY!"
    : text.includes("afternoon")
      ? "KEEP IT GOING!"
      : text.includes("evening")
        ? "ONE MORE TRACK?"
        : "NIGHT OWL MODE!";

  useEffect(() => {
    if (reducedMotion) {
      setTypedText(text);
      setDone(true);
      return;
    }

    setTypedText("");
    setDone(false);
    let index = 0;
    let timer: number;
    const typeNextCharacter = () => {
      index += 1;
      setTypedText(text.slice(0, index));
      if (index === text.length) {
        timer = window.setTimeout(() => setDone(true), 220);
        return;
      }

      const character = text[index - 1];
      const pause = character === " " ? 220 : 70 + Math.random() * 90;
      timer = window.setTimeout(typeNextCharacter, pause);
    };

    timer = window.setTimeout(typeNextCharacter, 260);

    return () => window.clearTimeout(timer);
  }, [reducedMotion, text]);

  return (
    <h1 className="home-greeting" aria-label={text}>
      <span
        className={`home-greeting-text${done ? "" : " is-typing"}`}
        aria-hidden="true"
      >
        {typedText}
      </span>
      {done && (
        <span className="home-greeting-character" aria-hidden="true">
          <span className="home-greeting-face">
            <span className="home-greeting-face-eye">•</span>
            <span className="home-greeting-face-smile">ᴗ</span>
            <span className="home-greeting-face-eye">•</span>
          </span>
          <span className="home-greeting-bubble">{message}</span>
        </span>
      )}
    </h1>
  );
}

function TrackCard({
  track,
  onContextMenu,
  onAlbumClick,
  onArtistClick,
}: {
  track: Track;
  onContextMenu: (e: React.MouseEvent, track: Track) => void;
  onAlbumClick: (track: Track) => void;
  onArtistClick: (track: Track) => void;
}) {
  const { artworkUrl } = useArtwork(track.id);
  const handlePlay = () =>
    runActionWithFeedback(() => playTrack(track.id), {
      failureMessage: `Couldn't play "${track.title}".`,
    });
  return (
    <div
      className="home-track-card"
      onContextMenu={(e) => onContextMenu(e, track)}
    >
      <div className="home-track-card-art">
        <button
          type="button"
          className="home-track-card-art-link"
          aria-label={`Open album ${track.album}`}
          onClick={() => onAlbumClick(track)}
        >
          {artworkUrl ? (
            <img src={artworkUrl} alt="" />
          ) : (
            <Music size={18} className="text-tertiary" />
          )}
        </button>
        <button
          type="button"
          className="home-track-card-overlay"
          onClick={(e) => {
            e.stopPropagation();
            void handlePlay();
          }}
          aria-label={`Play ${track.title}`}
        >
          <Play size={16} fill="currentColor" />
        </button>
      </div>
      <div className="home-track-card-info">
        <button
          type="button"
          className="home-track-card-title home-track-card-title-action truncate"
          aria-label={`Play ${track.title}`}
          onClick={() => void handlePlay()}
        >
          {track.title}
        </button>
        <button
          type="button"
          className="home-track-card-artist truncate"
          onClick={(e) => {
            e.stopPropagation();
            onArtistClick(track);
          }}
        >
          {track.artist}
        </button>
      </div>
    </div>
  );
}

function ArtistCard({ artist }: { artist: TopArtist }) {
  const { artworkUrl } = useArtwork(artist.artwork_track_id ?? "", {
    size: 128,
  });
  const setSelectedArtist = useUiStore((s) => s.setSelectedArtist);
  const setActiveSection = useUiStore((s) => s.setActiveSection);
  const setActiveLibraryView = useUiStore((s) => s.setActiveLibraryView);
  const artists = useLibraryStore((s) => s.artists);

  return (
    <button
      type="button"
      className="home-artist-card"
      aria-label={`Open artist ${artist.name}`}
      onClick={() => {
        const fullArtist = artists.find((a) => a.name === artist.name) || {
          name: artist.name,
          album_count: 0,
          track_count: 0,
        };
        setActiveSection("library");
        setActiveLibraryView("artists");
        setSelectedArtist(fullArtist);
      }}
    >
      <span className="home-artist-art">
        {artworkUrl ? (
          <img src={artworkUrl} alt="" />
        ) : (
          <Mic2 size={24} className="text-tertiary" />
        )}
      </span>
      <span className="home-artist-name truncate">{artist.name}</span>
      <span className="home-artist-plays">
        {artist.play_count.toLocaleString()} plays
      </span>
    </button>
  );
}

function LibraryStats({
  tracks,
  albums,
  artists,
  totalSecs,
}: {
  tracks: number;
  albums: number;
  artists: number;
  totalSecs: number;
}) {
  const formatDuration = (secs: number) => {
    const d = Math.floor(secs / 86400);
    const h = Math.floor((secs % 86400) / 3600);
    const m = Math.floor((secs % 3600) / 60);
    if (d > 0) return `${d}d ${h}h`;
    if (h > 0) return `${h}h ${m}m`;
    return `${m}m`;
  };

  return (
    <div className="home-stats-row">
      <div className="home-stat">
        <span className="home-stat-value">{tracks.toLocaleString()}</span>
        <span className="home-stat-label">songs</span>
      </div>
      <div className="home-stat-sep" />
      <div className="home-stat">
        <span className="home-stat-value">{albums.toLocaleString()}</span>
        <span className="home-stat-label">albums</span>
      </div>
      <div className="home-stat-sep" />
      <div className="home-stat">
        <span className="home-stat-value">{artists.toLocaleString()}</span>
        <span className="home-stat-label">artists</span>
      </div>
      <div className="home-stat-sep" />
      <div className="home-stat">
        <span className="home-stat-value">{formatDuration(totalSecs)}</span>
        <span className="home-stat-label">of music</span>
      </div>
    </div>
  );
}

// ─── Main component ──────────────────────────────────────────────────────────

export default function HomeView() {
  const prefersReducedMotion = usePrefersReducedMotion();
  const reduceVisualEffects = useSettingsStore((s) => s.reduceVisualEffects);
  const reducedMotion = prefersReducedMotion || reduceVisualEffects;
  const tracks = useLibraryStore((s) => s.tracks);
  const isLibraryLoaded = useLibraryStore((s) => s.isLoaded);
  const libraryLoadError = useLibraryStore((s) => s.libraryLoadError);
  const albums = useLibraryStore((s) => s.albums);
  const artists = useLibraryStore((s) => s.artists);
  const setActiveSection = useUiStore((s) => s.setActiveSection);
  const setActiveLibraryView = useUiStore((s) => s.setActiveLibraryView);
  const setSelectedAlbum = useUiStore((s) => s.setSelectedAlbum);
  const setSelectedArtist = useUiStore((s) => s.setSelectedArtist);
  const isQueueOpen = useUiStore((s) => s.isQueueOpen);
  const isTrackDetailsOpen = useUiStore((s) => s.isTrackDetailsOpen);
  const setSearchOpen = useUiStore((s) => s.setSearchOpen);
  const globalSearchTitle = `Global search (${getModifierLabel(navigator.userAgent)}+K)`;
  const isRightPanelOpen = isQueueOpen || isTrackDetailsOpen;

  const currentTrackId = usePlayerStore((s) => s.currentTrack?.id);

  const [contextMenu, setContextMenu] = useState<{
    x: number;
    y: number;
    track: Track;
  } | null>(null);

  const [selectedTrackForPlaylist, setSelectedTrackForPlaylist] =
    useState<Track | null>(null);
  const [metadataTrack, setMetadataTrack] = useState<Track | null>(null);

  const handleContextMenu = (e: React.MouseEvent, track: Track) => {
    e.preventDefault();
    setContextMenu({ x: e.clientX, y: e.clientY, track });
  };

  const getContextMenuItems = (track: Track): ContextMenuItem[] => [
    {
      label: "Play",
      icon: <Play size={14} />,
      onClick: () => {
        void runActionWithFeedback(() => playTrack(track.id), {
          failureMessage: `Couldn't play "${track.title}".`,
        });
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
      icon: <Disc3 size={14} />,
      onClick: () => {
        const album = findTrackAlbum(albums, track);
        if (album) setSelectedAlbum(album);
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

  const [recentlyPlayed, setRecentlyPlayed] = useState<Track[]>([]);
  const [topArtists, setTopArtists] = useState<TopArtist[]>([]);
  const [recentlyAdded, setRecentlyAdded] = useState<Track[]>([]);
  const historyRevision = useHistoryRevisionStore((s) => s.revision);

  // A successful history clear (e.g. from Settings) drops the history-derived
  // sections immediately; Recently Added is not history and stays untouched.
  // biome-ignore lint/correctness/useExhaustiveDependencies: historyRevision intentionally re-runs the clear when a history clear succeeds
  useEffect(() => {
    setRecentlyPlayed([]);
    setTopArtists([]);
  }, [historyRevision]);

  const loadHistoryData = useCallback(async () => {
    const revisionAtStart = useHistoryRevisionStore.getState().revision;
    const [rp, ta, ra] = await Promise.allSettled([
      getRecentlyPlayed(),
      getTopArtistsPlayed(),
      getRecentlyAddedTracks(),
    ]);
    // Results read before a clear must not repopulate the cleared sections.
    const historyStillCurrent =
      useHistoryRevisionStore.getState().revision === revisionAtStart;
    if (historyStillCurrent && rp.status === "fulfilled")
      setRecentlyPlayed(rp.value);
    if (historyStillCurrent && ta.status === "fulfilled")
      setTopArtists(ta.value);
    if (ra.status === "fulfilled") setRecentlyAdded(ra.value);
  }, []);

  // Full load on mount
  useEffect(() => {
    loadHistoryData();
  }, [loadHistoryData]);

  // Debounced refresh on track change — waits 400ms so rapid skipping collapses
  // into one fetch instead of hammering the DB Mutex on every next-track press.
  useEffect(() => {
    if (!currentTrackId) return;
    const timer = setTimeout(async () => {
      const revisionAtStart = useHistoryRevisionStore.getState().revision;
      const [rp, ta] = await Promise.allSettled([
        getRecentlyPlayed(),
        getTopArtistsPlayed(),
      ]);
      if (useHistoryRevisionStore.getState().revision !== revisionAtStart)
        return;
      if (rp.status === "fulfilled") setRecentlyPlayed(rp.value);
      if (ta.status === "fulfilled") setTopArtists(ta.value);
    }, 400);
    return () => clearTimeout(timer);
  }, [currentTrackId]);

  const greeting = useMemo(() => {
    const h = new Date().getHours();
    if (h < 5 || h >= 22) return "Up late?";
    if (h < 12) return "Good morning";
    if (h < 17) return "Good afternoon";
    return "Good evening";
  }, []);

  const spotlightAlbum = useMemo(() => {
    if (albums.length === 0) return null;
    return albums[Math.floor(Math.random() * albums.length)];
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [albums.length]);

  const recentAlbums = useMemo(
    () => [...albums].reverse().slice(0, 8),
    [albums],
  );
  const totalDurationSecs = useMemo(
    () => tracks.reduce((acc, track) => acc + track.duration_secs, 0),
    [tracks],
  );

  const handleShuffleAll = () => {
    if (tracks.length === 0) return;
    return runActionWithFeedback(
      async () => {
        const startIndex = randomIndex(tracks.length);
        await playTracksAtomic(
          tracks.map(({ id }) => id),
          startIndex,
          true,
        );
      },
      { failureMessage: "Couldn't shuffle the library." },
    );
  };

  const handlePlaySpotlight = () => {
    if (!spotlightAlbum) return;
    const albumTracks = tracks.filter(
      (t) =>
        t.album === spotlightAlbum.name &&
        t.album_artist === spotlightAlbum.artist,
    );
    if (albumTracks.length === 0) return;
    return runActionWithFeedback(
      async () => {
        await playTracksAtomic(
          albumTracks.map(({ id }) => id),
          0,
          false,
        );
      },
      {
        failureMessage: `Couldn't play the featured album "${spotlightAlbum.name}".`,
      },
    );
  };

  const handleTrackAlbumClick = useCallback(
    (track: Track) => {
      const album = findTrackAlbum(albums, track);
      if (album) setSelectedAlbum(album);
    },
    [albums, setSelectedAlbum],
  );

  const handleTrackArtistClick = useCallback(
    (track: Track) => {
      const artist =
        artists.find((candidate) => candidate.name === track.artist) ??
        artists.find((candidate) => candidate.name === track.album_artist);
      if (artist) setSelectedArtist(artist);
    },
    [artists, setSelectedArtist],
  );

  const homeScrollRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const root = homeScrollRef.current;
    if (!root) return;

    const targets = root.querySelectorAll<HTMLElement>(
      ".quick-actions-grid, .home-section, .home-feature",
    );
    targets.forEach((target) => target.classList.add("home-scroll-reveal"));

    if (reducedMotion) {
      targets.forEach((target) => target.classList.add("is-visible"));
      return;
    }

    const observer = new IntersectionObserver(
      (entries) => {
        entries.forEach((entry) => {
          if (entry.isIntersecting) {
            entry.target.classList.add("is-visible");
          } else if (
            entry.rootBounds &&
            entry.boundingClientRect.top > entry.rootBounds.bottom
          ) {
            entry.target.classList.remove("is-visible");
          }
        });
      },
      { root, threshold: 0.14, rootMargin: "0px 0px -18%" },
    );

    targets.forEach((target) => observer.observe(target));

    return () => observer.disconnect();
  }, [
    reducedMotion,
    recentlyPlayed.length,
    topArtists.length,
    recentlyAdded.length,
    recentAlbums.length,
  ]);

  if (!isLibraryLoaded) {
    if (libraryLoadError) return <div className="home-scroll-wrapper" />;
    return (
      <div className="home-scroll-wrapper">
        <div className="home-view home-loading" aria-busy="true" role="status">
          <Music size={30} aria-hidden="true" />
          <span>Loading your library…</span>
        </div>
      </div>
    );
  }

  if (tracks.length === 0) {
    return (
      <div className="home-scroll-wrapper scrollbar-host">
        <div className="home-view home-empty" ref={homeScrollRef}>
          <div className="home-greeting-container">
            <div>
              <div className="home-eyebrow-row">
                <div className="home-eyebrow">Your library</div>
                <button
                  type="button"
                  className="home-search-trigger"
                  onClick={() => setSearchOpen(true)}
                  title={globalSearchTitle}
                  aria-label="Search all songs, albums, and artists"
                >
                  <Search size={14} />
                </button>
              </div>
              <AnimatedGreeting text={greeting} reducedMotion={reducedMotion} />
            </div>
          </div>
          <div className="home-empty-state">
            <Music size={56} className="text-tertiary" />
            <h2>Your library is empty</h2>
            <p>Add some music folders to get started.</p>
          </div>
        </div>
        <CustomScrollbar scrollRef={homeScrollRef} />
      </div>
    );
  }

  return (
    <div className="home-scroll-wrapper scrollbar-host">
      <div
        className={`home-view${isRightPanelOpen ? " home-view--right-panel-open" : ""}`}
        ref={homeScrollRef}
      >
        {/* Masthead */}
        <div className="home-masthead">
          <div className="home-header">
            <div className="home-greeting-container">
              <div>
                <div className="home-eyebrow-row">
                  <div className="home-eyebrow">Listen now</div>
                  <button
                    type="button"
                    className="home-search-trigger"
                    onClick={() => setSearchOpen(true)}
                    title={globalSearchTitle}
                    aria-label="Search all songs, albums, and artists"
                  >
                    <Search size={14} />
                  </button>
                </div>
                <AnimatedGreeting
                  text={greeting}
                  reducedMotion={reducedMotion}
                />
              </div>
            </div>
            <p className="home-intro-copy">
              Pick up where you left off, or let the next track surprise you.
            </p>
            <LibraryStats
              tracks={tracks.length}
              albums={albums.length}
              artists={artists.length}
              totalSecs={totalDurationSecs}
            />
          </div>
        </div>

        {/* Quick Actions */}
        <div className="quick-actions-grid">
          <button
            type="button"
            className="quick-action-card"
            onClick={handleShuffleAll}
          >
            <div className="quick-action-icon">
              <Shuffle size={22} />
            </div>
            <div className="quick-action-details">
              <h3>Shuffle All</h3>
              <p>Play {tracks.length.toLocaleString()} tracks randomly</p>
            </div>
          </button>
          <button
            type="button"
            className="quick-action-card"
            onClick={() => {
              setActiveSection("library");
              setActiveLibraryView("songs");
            }}
          >
            <div className="quick-action-icon">
              <ListMusic size={22} />
            </div>
            <div className="quick-action-details">
              <h3>All Songs</h3>
              <p>Browse your full library</p>
            </div>
          </button>
          <button
            type="button"
            className="quick-action-card"
            onClick={() => {
              setActiveSection("library");
              setActiveLibraryView("artists");
            }}
          >
            <div className="quick-action-icon">
              <Mic2 size={22} />
            </div>
            <div className="quick-action-details">
              <h3>Browse Artists</h3>
              <p>{artists.length.toLocaleString()} artists in library</p>
            </div>
          </button>
        </div>

        {/* Recently Played */}
        {recentlyPlayed.length > 0 && (
          <div className="home-section home-section--recently-played">
            <div className="home-section-header">
              <h2 className="section-title">Recently played</h2>
            </div>
            <ScrollArea
              orientation="horizontal"
              controls
              className="home-track-cards-row-wrapper"
              viewportClassName="home-track-cards-row"
            >
              {recentlyPlayed.map((track) => (
                <TrackCard
                  key={track.id}
                  track={track}
                  onContextMenu={handleContextMenu}
                  onAlbumClick={handleTrackAlbumClick}
                  onArtistClick={handleTrackArtistClick}
                />
              ))}
            </ScrollArea>
          </div>
        )}

        {/* Top Artists */}
        {topArtists.length > 0 && (
          <div className="home-section home-section--top-artists">
            <div className="home-section-header">
              <h2 className="section-title">Top artists</h2>
              <button
                type="button"
                className="home-see-all"
                onClick={() => {
                  setActiveSection("library");
                  setActiveLibraryView("artists");
                }}
              >
                See all <ChevronRight size={14} />
              </button>
            </div>
            <ScrollArea
              orientation="horizontal"
              controls
              className="home-track-cards-row-wrapper"
              viewportClassName="home-artist-row"
            >
              {topArtists.map((a) => (
                <ArtistCard key={a.name} artist={a} />
              ))}
            </ScrollArea>
          </div>
        )}

        {/* Recently Added Tracks */}
        {recentlyAdded.length > 0 && (
          <div className="home-section home-section--recently-added">
            <div className="home-section-header">
              <h2 className="section-title">Recently added</h2>
              <button
                type="button"
                className="home-see-all"
                onClick={() => {
                  setActiveSection("library");
                  setActiveLibraryView("songs");
                }}
              >
                See all <ChevronRight size={14} />
              </button>
            </div>
            <ScrollArea
              orientation="horizontal"
              controls
              className="home-track-cards-row-wrapper"
              viewportClassName="home-track-cards-row"
            >
              {recentlyAdded.slice(0, 12).map((track) => (
                <TrackCard
                  key={track.id}
                  track={track}
                  onContextMenu={handleContextMenu}
                  onAlbumClick={handleTrackAlbumClick}
                  onArtistClick={handleTrackArtistClick}
                />
              ))}
            </ScrollArea>
          </div>
        )}

        {/* Recently Added Albums */}
        {recentAlbums.length > 0 && (
          <div className="home-section home-section--recent-albums">
            <div className="home-section-header">
              <h2 className="section-title">Recent albums</h2>
              <button
                type="button"
                className="home-see-all"
                onClick={() => {
                  setActiveSection("library");
                  setActiveLibraryView("albums");
                }}
              >
                See all <ChevronRight size={14} />
              </button>
            </div>
            <div className="home-album-shelf">
              <AlbumGrid albums={recentAlbums} horizontal={true} />
            </div>
          </div>
        )}

        {/* Album Spotlight */}
        {spotlightAlbum && (
          <SpotlightCard
            album={spotlightAlbum}
            onPlay={handlePlaySpotlight}
            onNavigate={() => {
              setActiveSection("library");
              setSelectedAlbum(spotlightAlbum);
            }}
            onViewAlbums={() => {
              setActiveSection("library");
              setActiveLibraryView("albums");
            }}
          />
        )}
      </div>
      <CustomScrollbar scrollRef={homeScrollRef} />

      {contextMenu && (
        <ContextMenu
          x={contextMenu.x}
          y={contextMenu.y}
          items={getContextMenuItems(contextMenu.track)}
          onClose={() => setContextMenu(null)}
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
    </div>
  );
}

// ─── Spotlight ────────────────────────────────────────────────────────────────

function SpotlightCard({
  album,
  onPlay,
  onNavigate,
  onViewAlbums,
}: {
  album: import("../../shared/types").Album;
  onPlay: () => void;
  onNavigate: () => void;
  onViewAlbums: () => void;
}) {
  const { artworkUrl } = useArtwork(album.artwork_track_id ?? "", {
    size: 768,
  });
  return (
    <div className="home-feature">
      <div className="spotlight-card">
        <div
          className="spotlight-bg"
          style={
            artworkUrl ? { backgroundImage: `url(${artworkUrl})` } : undefined
          }
        />
        <div className="spotlight-art">
          {artworkUrl ? (
            <img src={artworkUrl} alt="" />
          ) : (
            <Disc3 size={48} className="text-tertiary" />
          )}
        </div>
        <div className="spotlight-info">
          <div className="spotlight-label">From your collection</div>
          <button
            type="button"
            className="spotlight-title spotlight-title-action"
            aria-label={`Open album ${album.name}`}
            onClick={onNavigate}
          >
            {album.name}
          </button>
          <div className="spotlight-artist">
            {album.artist}
            {album.year ? ` · ${album.year}` : ""}
          </div>
          <div className="spotlight-meta">{album.track_count} tracks</div>
          <div className="spotlight-actions">
            <button
              type="button"
              className="spotlight-play-btn"
              onClick={(e) => {
                e.stopPropagation();
                onPlay();
              }}
            >
              <Play size={16} fill="currentColor" /> Play Album
            </button>
            <button
              type="button"
              className="spotlight-browse-btn"
              onClick={(e) => {
                e.stopPropagation();
                onViewAlbums();
              }}
            >
              Browse Albums
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
