import {
  Clock,
  Hash,
  ListPlus,
  MoreHorizontal,
  Music,
  Play,
  Shuffle,
  Trash2,
} from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { useUiStore } from "../../app/state/uiStore";
import type { PlaylistEntry } from "../../infrastructure/ipc/tauri";
import {
  addTracksToQueue,
  deletePlaylist,
  getPlaylistEntries,
  playTracks as playTracksAtomic,
} from "../../infrastructure/ipc/tauri";
import ConfirmDialog from "../../shared/components/ConfirmDialog";
import ContextMenu, {
  type ContextMenuItem,
} from "../../shared/components/ContextMenu";
import CustomScrollbar from "../../shared/components/CustomScrollbar";
import { useArtwork } from "../../shared/hooks/useArtwork";
import { useToastStore } from "../../shared/state/toastStore";
import type { Track } from "../../shared/types";
import {
  notifyActionFailure,
  runActionWithFeedback,
} from "../../shared/utils/actionFeedback";
import { formatTime } from "../../shared/utils/formatTime";
import { useLibraryStore } from "../library/libraryStore";
import SongTable from "../library/SongTable";
import { useSettingsStore } from "../settings/settingsStore";
import { shouldRotatePlaylistArtwork } from "./playlistRotation";
import "./PlaylistView.css";

type ArtworkLayerRole = "current" | "previous" | "next";
type PlaylistLoad = {
  playlistId: string;
  status: "loading" | "ready" | "error";
  entries: PlaylistEntry[];
};
const EMPTY_ENTRIES: PlaylistEntry[] = [];

function ArtworkLayer({
  track,
  role,
}: {
  track: Track;
  role: ArtworkLayerRole;
}) {
  const { artworkUrl } = useArtwork(track.id);
  if (!artworkUrl) return null;
  return (
    <img
      src={artworkUrl}
      alt="Playlist Cover"
      className={`playlist-art-layer ${role}`}
    />
  );
}

function PlaylistArtwork({ tracks }: { tracks: Track[] }) {
  const reduceVisualEffects = useSettingsStore((s) => s.reduceVisualEffects);
  // Get up to 10 unique albums to rotate through
  const sampleTracks = useMemo(() => {
    const seenAlbums = new Set<string>();
    const sampled: Track[] = [];
    for (const t of tracks) {
      const albumKey = `${t.album}-${t.album_artist}`;
      if (!seenAlbums.has(albumKey)) {
        seenAlbums.add(albumKey);
        sampled.push(t);
        if (sampled.length >= 10) break;
      }
    }
    return sampled;
  }, [tracks]);

  const [currentIndex, setCurrentIndex] = useState(0);
  const [previousIndex, setPreviousIndex] = useState<number | null>(null);
  const [windowActive, setWindowActive] = useState(
    () => !document.hidden && document.hasFocus(),
  );

  useEffect(() => {
    const updateWindowActivity = () => {
      setWindowActive(!document.hidden && document.hasFocus());
    };
    window.addEventListener("focus", updateWindowActivity);
    window.addEventListener("blur", updateWindowActivity);
    document.addEventListener("visibilitychange", updateWindowActivity);
    return () => {
      window.removeEventListener("focus", updateWindowActivity);
      window.removeEventListener("blur", updateWindowActivity);
      document.removeEventListener("visibilitychange", updateWindowActivity);
    };
  }, []);

  useEffect(() => {
    setCurrentIndex(0);
    setPreviousIndex(null);
  }, [sampleTracks]);

  useEffect(() => {
    if (
      !shouldRotatePlaylistArtwork(
        sampleTracks.length,
        windowActive,
        reduceVisualEffects,
      )
    )
      return;
    const interval = setInterval(() => {
      setCurrentIndex((current) => {
        setPreviousIndex(current);
        return (current + 1) % sampleTracks.length;
      });
    }, 8000); // 8 seconds per image
    return () => clearInterval(interval);
  }, [sampleTracks.length, windowActive, reduceVisualEffects]);

  const artworkLayers = useMemo(() => {
    if (sampleTracks.length === 0) return [];
    const safeCurrentIndex = currentIndex % sampleTracks.length;
    if (reduceVisualEffects) {
      return [{ index: safeCurrentIndex, role: "current" as const }];
    }

    const nextIndex = (safeCurrentIndex + 1) % sampleTracks.length;
    const roles = [
      { index: safeCurrentIndex, role: "current" as const },
      ...(previousIndex === null
        ? []
        : [
            {
              index: previousIndex % sampleTracks.length,
              role: "previous" as const,
            },
          ]),
      { index: nextIndex, role: "next" as const },
    ];
    return roles.filter(
      (layer, index) =>
        roles.findIndex((candidate) => candidate.index === layer.index) ===
        index,
    );
  }, [currentIndex, previousIndex, reduceVisualEffects, sampleTracks.length]);

  return (
    <div className="playlist-art-placeholder">
      {sampleTracks.length > 0 ? (
        artworkLayers.map(({ index, role }) => (
          <ArtworkLayer
            key={sampleTracks[index].id}
            track={sampleTracks[index]}
            role={role}
          />
        ))
      ) : (
        <Music size={64} />
      )}
    </div>
  );
}

export default function PlaylistView() {
  const activePlaylist = useUiStore((s) => s.activePlaylist);
  const playlistId = activePlaylist?.id;
  const setActiveSection = useUiStore((s) => s.setActiveSection);
  const setActivePlaylist = useUiStore((s) => s.setActivePlaylist);
  const addToast = useToastStore((s) => s.addToast);
  const [load, setLoad] = useState<PlaylistLoad | null>(null);
  const [menuPos, setMenuPos] = useState<{
    x: number;
    y: number;
    playlistId: string;
  } | null>(null);
  const [deletePlaylistId, setDeletePlaylistId] = useState<string | null>(null);
  const [scrollElement, setScrollElement] = useState<HTMLDivElement | null>(
    null,
  );
  const viewContentRef = useMemo(
    () => ({ current: scrollElement }),
    [scrollElement],
  );

  useEffect(() => {
    setMenuPos(null);
    setDeletePlaylistId(null);
    let isCurrent = true;

    if (playlistId) {
      setLoad({ playlistId, status: "loading", entries: [] });
      getPlaylistEntries(playlistId)
        .then((entries) => {
          if (isCurrent) {
            setLoad({ playlistId, status: "ready", entries });
          }
        })
        .catch((err) => {
          if (isCurrent) {
            console.error("Failed to fetch playlist tracks:", err);
            notifyActionFailure(err, "Couldn't load songs in this playlist.");
            setLoad({ playlistId, status: "error", entries: [] });
          }
        });
    }

    return () => {
      isCurrent = false;
    };
  }, [playlistId]);

  const currentLoad =
    activePlaylist && load?.playlistId === activePlaylist.id ? load : null;
  const isLoading =
    !!activePlaylist && (!currentLoad || currentLoad.status === "loading");
  const entries =
    currentLoad?.status === "ready" ? currentLoad.entries : EMPTY_ENTRIES;
  const tracks = useMemo(() => entries.map((entry) => entry.track), [entries]);
  const entryIds = useMemo(() => entries.map((entry) => entry.id), [entries]);
  const canPlay = currentLoad?.status === "ready" && tracks.length > 0;

  const handleDeletePlaylist = async () => {
    if (!activePlaylist) return;

    try {
      await deletePlaylist(activePlaylist.id);
      useLibraryStore.setState(({ playlists }) => ({
        playlists: playlists.filter(({ id }) => id !== activePlaylist.id),
      }));
      addToast(`Deleted playlist "${activePlaylist.name}"`, "success");

      // Navigate away
      if (useUiStore.getState().activePlaylist?.id === activePlaylist.id) {
        setActivePlaylist(null);
        setActiveSection("home");
      }
      setDeletePlaylistId((id) => (id === activePlaylist.id ? null : id));
    } catch (err) {
      console.error("Failed to delete playlist:", err);
      notifyActionFailure(err, "Couldn't delete the playlist.");
    }
  };

  const handleMenuClick = (e: React.MouseEvent) => {
    e.stopPropagation();
    if (activePlaylist)
      setMenuPos({ x: e.clientX, y: e.clientY, playlistId: activePlaylist.id });
  };

  const handleAddToQueue = async () => {
    if (!canPlay) return;

    try {
      await addTracksToQueue(tracks.map(({ id }) => id));
      addToast(`Added ${tracks.length} tracks to queue`, "success");
    } catch (err) {
      console.error("Failed to add tracks to queue", err);
      notifyActionFailure(err, "Couldn't add this playlist to the queue.");
    }
    setMenuPos(null);
  };

  const playTracks = (shuffle = false) =>
    runActionWithFeedback(
      async () => {
        if (!canPlay) return;
        const startIndex = shuffle
          ? Math.floor(Math.random() * tracks.length)
          : 0;
        await playTracksAtomic(
          tracks.map(({ id }) => id),
          startIndex,
          shuffle,
        );
      },
      {
        failureMessage: shuffle
          ? "Couldn't shuffle this playlist."
          : "Couldn't play this playlist.",
      },
    );

  const menuItems: ContextMenuItem[] = [
    ...(canPlay
      ? [
          {
            label: "Add to Queue",
            icon: <ListPlus size={14} />,
            onClick: handleAddToQueue,
          },
        ]
      : []),
    {
      label: "Delete Playlist",
      icon: <Trash2 size={14} />,
      isDanger: true,
      onClick: () => {
        setDeletePlaylistId(activePlaylist?.id ?? null);
        setMenuPos(null);
      },
    },
  ];

  if (!activePlaylist) {
    return (
      <div className="empty-state">
        <Music
          size={48}
          opacity={0.2}
          style={{ margin: "0 auto var(--space-md)" }}
        />
        <h3>No Playlist Selected</h3>
        <p>Select a playlist from the sidebar.</p>
      </div>
    );
  }

  const totalDurationSecs = tracks.reduce((acc, t) => acc + t.duration_secs, 0);

  return (
    <div className="playlist-view">
      <div className="playlist-header">
        <PlaylistArtwork tracks={tracks} />

        <div className="playlist-info">
          <div className="playlist-type">Playlist</div>
          <div className="playlist-title-row">
            <h1 className="playlist-name">{activePlaylist.name}</h1>
            <button
              type="button"
              className="icon-btn"
              title="Playlist Options"
              onClick={handleMenuClick}
            >
              <MoreHorizontal size={24} />
            </button>
          </div>
          <div className="playlist-meta">
            <span className="meta-item">
              <Hash size={14} />
              {tracks.length} {tracks.length === 1 ? "song" : "songs"}
            </span>
            <span className="meta-item">
              <Clock size={14} />
              {formatTime(totalDurationSecs)}
            </span>
          </div>
          <div className="playlist-actions">
            <button
              type="button"
              className="btn btn-primary"
              disabled={!canPlay}
              onClick={() => playTracks()}
            >
              <Play
                size={20}
                fill="currentColor"
                className="play-icon-offset"
              />
              Play
            </button>
            <button
              type="button"
              className="btn btn-ghost"
              disabled={!canPlay}
              onClick={() => playTracks(true)}
            >
              <Shuffle size={20} />
              Shuffle
            </button>
          </div>
        </div>
      </div>

      <div
        className="playlist-tracks scrollbar-host"
        ref={setScrollElement}
        style={{ overflowY: "auto", flex: 1, position: "relative" }}
      >
        {isLoading ? (
          <div className="empty-state">
            <div className="spinner animate-spin"></div>
            <p>Loading tracks...</p>
          </div>
        ) : currentLoad?.status === "error" ? (
          <div className="empty-state">
            <p>Couldn't load songs in this playlist.</p>
          </div>
        ) : tracks.length > 0 ? (
          <SongTable
            tracks={tracks}
            entryIds={entryIds}
            scrollRef={viewContentRef}
          />
        ) : (
          <div className="empty-state">
            <Music
              size={48}
              opacity={0.2}
              style={{ margin: "0 auto var(--space-md)" }}
            />
            <h3>This playlist is empty</h3>
            <p>Right-click any song in your library to add it here.</p>
          </div>
        )}
        <CustomScrollbar scrollRef={viewContentRef} />
      </div>

      {menuPos?.playlistId === activePlaylist.id && (
        <ContextMenu
          x={menuPos.x}
          y={menuPos.y}
          items={menuItems}
          onClose={() => setMenuPos(null)}
        />
      )}

      {deletePlaylistId === activePlaylist.id && (
        <ConfirmDialog
          title="Delete Playlist?"
          description={`Are you sure you want to delete “${activePlaylist.name}”? This action cannot be undone.`}
          confirmLabel="Delete"
          onConfirm={handleDeletePlaylist}
          onCancel={() => setDeletePlaylistId(null)}
        />
      )}
    </div>
  );
}
