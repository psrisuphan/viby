import { Disc, X } from "lucide-react";
import { useEffect, useState } from "react";
import { createPortal } from "react-dom";
import { getAlbumTracks } from "../../infrastructure/ipc/tauri";
import AccessibleDialog from "../../shared/components/AccessibleDialog";
import { useArtwork } from "../../shared/hooks/useArtwork";
import type { Album, Track } from "../../shared/types";
import { notifyActionFailure } from "../../shared/utils/actionFeedback";
import { formatTime } from "../../shared/utils/formatTime";
import "./TrackMetadataModal.css";

interface Props {
  album: Album;
  onClose: () => void;
}

interface FieldProps {
  label: string;
  value: string | number | null | undefined;
}

function Field({ label, value }: FieldProps) {
  if (value === null || value === undefined || value === "") return null;
  return (
    <div className="meta-field">
      <span className="meta-label">{label}</span>
      <span className="meta-value">{value}</span>
    </div>
  );
}

export default function AlbumInfoModal({ album, onClose }: Props) {
  const { artworkUrl } = useArtwork(album.artwork_track_id);
  const [tracks, setTracks] = useState<Track[]>([]);

  useEffect(() => {
    let active = true;
    getAlbumTracks(album.name, album.artist)
      .then((loadedTracks) => {
        if (active) setTracks(loadedTracks);
      })
      .catch((error) => {
        if (active) {
          notifyActionFailure(
            error,
            `Couldn't load tracks for "${album.name}".`,
          );
        }
      });
    return () => {
      active = false;
    };
  }, [album.name, album.artist]);

  const totalDuration = tracks.reduce((sum, t) => sum + t.duration_secs, 0);

  const genres = [...new Set(tracks.map((t) => t.genre).filter(Boolean))].join(
    ", ",
  );

  const discCount =
    tracks.length > 0
      ? Math.max(...tracks.map((t) => t.disc_number ?? 1))
      : null;

  return createPortal(
    <AccessibleDialog
      ariaLabel={`Album information: ${album.name}`}
      overlayClassName="modal-overlay"
      contentClassName="modal-content meta-modal glass-panel-heavy"
      onClose={onClose}
    >
      <button
        type="button"
        className="meta-close icon-btn"
        onClick={onClose}
        aria-label="Close album information"
      >
        <X size={18} />
      </button>

      <div className="meta-top">
        <div className="meta-artwork">
          {artworkUrl ? (
            <img src={artworkUrl} alt="" className="meta-artwork-img" />
          ) : (
            <div className="meta-artwork-placeholder">
              <Disc size={40} />
            </div>
          )}
        </div>

        <div className="meta-primary">
          <h2 className="meta-title">{album.name}</h2>
          <p className="meta-artist">{album.artist}</p>
          {album.year && <p className="meta-album">{album.year}</p>}
        </div>
      </div>

      <div className="meta-divider" />

      <div className="meta-grid">
        <Field label="Artist" value={album.artist} />
        <Field label="Year" value={album.year} />
        <Field label="Tracks" value={album.track_count} />
        <Field
          label="Discs"
          value={discCount && discCount > 1 ? discCount : null}
        />
        <Field
          label="Duration"
          value={tracks.length > 0 ? formatTime(totalDuration) : null}
        />
        <Field label="Genre" value={genres || null} />
      </div>
    </AccessibleDialog>,
    document.body,
  );
}
