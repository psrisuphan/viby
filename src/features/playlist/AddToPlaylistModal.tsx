import { ListMusic, Plus, X } from "lucide-react";
import { useRef, useState } from "react";
import {
  addToPlaylist,
  createPlaylist,
  getPlaylists,
} from "../../infrastructure/ipc/tauri";
import AccessibleDialog from "../../shared/components/AccessibleDialog";
import CustomScrollbar from "../../shared/components/CustomScrollbar";
import { useToastStore } from "../../shared/state/toastStore";
import type { Track } from "../../shared/types";
import { useLibraryStore } from "../library/libraryStore";
import "./AddToPlaylistModal.css";

type AddToPlaylistModalProps =
  | { track: Track; onClose: () => void }
  | { tracks: Track[]; onClose: () => void };

export default function AddToPlaylistModal(props: AddToPlaylistModalProps) {
  const tracks = "tracks" in props ? props.tracks : [props.track];
  const onClose = props.onClose;
  const trackIds = tracks.map(({ id }) => id);
  const playlists = useLibraryStore((s) => s.playlists);
  const setPlaylists = useLibraryStore((s) => s.setPlaylists);
  const addToast = useToastStore((s) => s.addToast);
  const [isCreating, setIsCreating] = useState(false);
  const [newPlaylistName, setNewPlaylistName] = useState("");
  const playlistListRef = useRef<HTMLDivElement>(null);

  const handleAddToPlaylist = async (
    playlistId: string,
    playlistName: string,
  ) => {
    try {
      await addToPlaylist(playlistId, trackIds);
      addToast(
        tracks.length === 1
          ? `Added to ${playlistName}`
          : `Added ${tracks.length} songs to ${playlistName}`,
        "success",
      );
      onClose();
    } catch (e) {
      console.error(e);
      addToast(`Failed to add to playlist`, "error");
    }
  };

  const handleCreateAndAdd = async (
    e: React.SyntheticEvent<HTMLFormElement>,
  ) => {
    e.preventDefault();
    if (!newPlaylistName.trim()) return;

    try {
      const newPlaylist = await createPlaylist(newPlaylistName.trim());
      await addToPlaylist(newPlaylist.id, trackIds);

      const updatedPlaylists = await getPlaylists();
      setPlaylists(updatedPlaylists);

      addToast(
        tracks.length === 1
          ? `Added to ${newPlaylist.name}`
          : `Added ${tracks.length} songs to ${newPlaylist.name}`,
        "success",
      );
      onClose();
    } catch (e) {
      console.error(e);
      addToast(`Failed to create playlist`, "error");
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
                value={newPlaylistName}
                onChange={(e) => setNewPlaylistName(e.target.value)}
              />
              <div className="form-actions">
                <button
                  type="button"
                  className="btn"
                  onClick={() => setIsCreating(false)}
                >
                  Cancel
                </button>
                <button
                  type="submit"
                  className="btn btn-primary"
                  disabled={!newPlaylistName.trim()}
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
