import { useEffect, useRef, useState } from "react";
import AccessibleDialog from "../../shared/components/AccessibleDialog";
import type { Playlist } from "../../shared/types";
import { formatInvokeError } from "../../shared/utils/errorMessage";
import { renameSavedPlaylist } from "./playlistMutations";
import "./RenamePlaylistDialog.css";

export default function RenamePlaylistDialog({
  playlist,
  onClose,
}: {
  playlist: Playlist;
  onClose: () => void;
}) {
  const inputRef = useRef<HTMLInputElement>(null);
  const [name, setName] = useState(playlist.name);
  const [isSaving, setIsSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const newName = name.trim();
  const canSave = !isSaving && newName !== "" && newName !== playlist.name;

  useEffect(() => inputRef.current?.select(), []);

  const handleSubmit = async (event: React.SyntheticEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (!canSave) return;
    setIsSaving(true);
    setError(null);
    try {
      await renameSavedPlaylist(playlist.id, newName);
      onClose();
    } catch (err) {
      console.error("Failed to rename playlist:", err);
      setError(formatInvokeError(err, "Couldn't rename the playlist."));
      setIsSaving(false);
    }
  };

  return (
    <AccessibleDialog
      ariaLabel="Rename playlist"
      overlayClassName="modal-overlay"
      contentClassName="modal-content glass-panel-heavy create-playlist-modal"
      noDrag
      // Stay open until the write settles, so a failure is never lost.
      closeOnEscape={!isSaving}
      closeOnBackdrop={!isSaving}
      onClose={onClose}
    >
      <h2>Rename Playlist</h2>
      <form className="rename-playlist-form" onSubmit={handleSubmit}>
        <input
          ref={inputRef}
          type="text"
          className="search-input"
          aria-label="Playlist name"
          aria-invalid={error !== null}
          data-dialog-initial-focus
          value={name}
          onChange={(event) => {
            setName(event.target.value);
            setError(null);
          }}
        />
        {error && (
          <p className="rename-playlist-error" role="alert">
            {error}
          </p>
        )}
        <div className="rename-playlist-actions">
          <button
            type="button"
            className="btn btn-ghost"
            disabled={isSaving}
            onClick={onClose}
          >
            Cancel
          </button>
          <button type="submit" className="btn btn-primary" disabled={!canSave}>
            Rename
          </button>
        </div>
      </form>
    </AccessibleDialog>
  );
}
