import { ListMusic, Plus, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import AccessibleDialog from "../../shared/components/AccessibleDialog";
import CustomScrollbar from "../../shared/components/CustomScrollbar";
import { useToastStore } from "../../shared/state/toastStore";
import type { Playlist, Track } from "../../shared/types";
import { useLibraryStore } from "../library/libraryStore";
import { addToSavedPlaylist, createSavedPlaylist } from "./playlistMutations";
import "./AddToPlaylistModal.css";

type AddToPlaylistModalProps =
  | { track: Track; onClose: () => void }
  | { tracks: Track[]; onClose: () => void };

export default function AddToPlaylistModal(props: AddToPlaylistModalProps) {
  const tracks = "tracks" in props ? props.tracks : [props.track];
  const onClose = props.onClose;
  const trackIds = tracks.map(({ id }) => id);
  const playlists = useLibraryStore((s) => s.playlists);
  const addToast = useToastStore((s) => s.addToast);
  const [isCreating, setIsCreating] = useState(false);
  const [newPlaylistName, setNewPlaylistName] = useState("");
  const [isPending, setIsPending] = useState(false);
  // A playlist created during a partial failure is only reusable for a retry
  // with the exact submitted name in the same dialog session (track set).
  const [createdPlaylistBinding, setCreatedPlaylistBinding] = useState<{
    playlist: Playlist;
    name: string;
    trackIdsKey: string;
  } | null>(null);
  const playlistListRef = useRef<HTMLDivElement>(null);
  const pendingRef = useRef(false);
  // A dialog session identifies this mounted instance for the current tracks.
  // Cleanup cancels outstanding callbacks, so a request started by an older
  // dialog cannot close (or toast over) a newer one.
  const trackIdsKey = trackIds.join("\u0000");
  const sessionCounterRef = useRef(0);
  const activeSessionRef = useRef<number | null>(null);
  // biome-ignore lint/correctness/useExhaustiveDependencies: trackIdsKey intentionally rotates the session when the tracked songs change
  useEffect(() => {
    const session = ++sessionCounterRef.current;
    activeSessionRef.current = session;
    // A new session (different tracks) discards any create-and-add retry
    // binding and create-form state from the previous session.
    setCreatedPlaylistBinding(null);
    setNewPlaylistName("");
    setIsCreating(false);
    return () => {
      if (activeSessionRef.current === session) {
        activeSessionRef.current = null;
      }
    };
  }, [trackIdsKey]);

  const beginPending = () => {
    if (pendingRef.current) return false;
    pendingRef.current = true;
    setIsPending(true);
    return true;
  };
  const endPending = () => {
    pendingRef.current = false;
    setIsPending(false);
  };
  const isCurrentSession = (session: number | null) =>
    session !== null && activeSessionRef.current === session;

  const handleAddToPlaylist = async (
    playlistId: string,
    playlistName: string,
  ) => {
    if (!beginPending()) return;
    const session = activeSessionRef.current;
    try {
      await addToSavedPlaylist(playlistId, trackIds);
      if (!isCurrentSession(session)) return;
      addToast(
        tracks.length === 1
          ? `Added to ${playlistName}`
          : `Added ${tracks.length} songs to ${playlistName}`,
        "success",
      );
      onClose();
    } catch (e) {
      console.error(e);
      if (isCurrentSession(session)) {
        addToast(`Failed to add to playlist`, "error");
      }
    } finally {
      endPending();
    }
  };

  const handleCreateAndAdd = async (
    e: React.SyntheticEvent<HTMLFormElement>,
  ) => {
    e.preventDefault();
    if (!newPlaylistName.trim()) return;
    if (!beginPending()) return;
    const session = activeSessionRef.current;
    const submittedName = newPlaylistName.trim();
    const submittedTrackIdsKey = trackIdsKey;
    // Remember a successfully created playlist so a retry after a partial
    // failure adds to it instead of creating a duplicate — but only when the
    // retry uses the exact same name in the same session. A changed name
    // creates the newly named playlist instead of silently reusing this one.
    let playlistForAdd: Playlist | null =
      createdPlaylistBinding &&
      createdPlaylistBinding.name === submittedName &&
      createdPlaylistBinding.trackIdsKey === submittedTrackIdsKey
        ? createdPlaylistBinding.playlist
        : null;
    try {
      if (!playlistForAdd) {
        playlistForAdd = await createSavedPlaylist(submittedName);
        if (isCurrentSession(session)) {
          setCreatedPlaylistBinding({
            playlist: playlistForAdd,
            name: submittedName,
            trackIdsKey: submittedTrackIdsKey,
          });
        }
      }
      await addToSavedPlaylist(playlistForAdd.id, trackIds);
      if (!isCurrentSession(session)) return;

      addToast(
        tracks.length === 1
          ? `Added to ${playlistForAdd.name}`
          : `Added ${tracks.length} songs to ${playlistForAdd.name}`,
        "success",
      );
      onClose();
    } catch (e) {
      console.error(e);
      if (!isCurrentSession(session)) return;
      if (playlistForAdd) {
        addToast(
          `Playlist "${playlistForAdd.name}" was created, but adding failed. Retry will add to the existing playlist.`,
          "error",
        );
      } else {
        addToast(`Failed to create playlist`, "error");
      }
    } finally {
      endPending();
    }
  };

  return (
    <AccessibleDialog
      ariaLabel="Add to playlist"
      overlayClassName="modal-overlay"
      contentClassName="modal-content glass-panel-heavy add-playlist-modal"
      onClose={onClose}
    >
      <div className="modal-header">
        <h2>Add to Playlist</h2>
        <button
          type="button"
          className="icon-btn"
          aria-label="Close add to playlist"
          onClick={onClose}
        >
          <X size={20} />
        </button>
      </div>

      <div className="modal-track-preview">
        <div className="track-title truncate">
          {tracks.length === 1
            ? tracks[0].title
            : `${tracks.length} songs selected`}
        </div>
        <div className="track-artist truncate">
          {tracks.length === 1
            ? tracks[0].artist
            : "Add all selected songs to a playlist"}
        </div>
      </div>

      <div className="playlist-selection-wrapper scrollbar-host">
        <div className="playlist-selection-list" ref={playlistListRef}>
          {!isCreating && (
            <button
              type="button"
              className="playlist-list-item new-playlist-btn"
              disabled={isPending}
              onClick={() => setIsCreating(true)}
            >
              <div className="playlist-icon-wrapper">
                <Plus size={16} />
              </div>
              <span>New Playlist...</span>
            </button>
          )}

          {isCreating && (
            <form onSubmit={handleCreateAndAdd} className="new-playlist-form">
              <input
                type="text"
                autoFocus
                placeholder="Playlist name"
                className="search-input"
                disabled={isPending}
                value={newPlaylistName}
                onChange={(e) => setNewPlaylistName(e.target.value)}
              />
              <div className="form-actions">
                <button
                  type="button"
                  className="btn"
                  disabled={isPending}
                  onClick={() => {
                    // Leaving create mode resets the retry binding.
                    setIsCreating(false);
                    setCreatedPlaylistBinding(null);
                  }}
                >
                  Cancel
                </button>
                <button
                  type="submit"
                  className="btn btn-primary"
                  disabled={isPending || !newPlaylistName.trim()}
                >
                  Create
                </button>
              </div>
            </form>
          )}

          {playlists.map((playlist) => (
            <button
              type="button"
              key={playlist.id}
              className="playlist-list-item"
              disabled={isPending}
              onClick={() => handleAddToPlaylist(playlist.id, playlist.name)}
            >
              <div className="playlist-icon-wrapper">
                <ListMusic size={16} />
              </div>
              <div className="playlist-list-info">
                <span className="playlist-list-name truncate">
                  {playlist.name}
                </span>
                <span className="playlist-list-count">
                  {playlist.track_count} songs
                </span>
              </div>
            </button>
          ))}

          {playlists.length === 0 && !isCreating && (
            <div className="empty-playlists-msg">
              No playlists found. Create one above!
            </div>
          )}
        </div>
        <CustomScrollbar scrollRef={playlistListRef} />
      </div>
    </AccessibleDialog>
  );
}
