import { ArrowLeft, Disc, Play, Shuffle } from "lucide-react";
import { type RefObject, useEffect, useMemo, useState } from "react";
import { useUiStore } from "../../app/state/uiStore";
import {
  getAlbumTracks,
  playTracks as playTracksAtomic,
} from "../../infrastructure/ipc/tauri";
import { useArtwork } from "../../shared/hooks/useArtwork";
import type { Track } from "../../shared/types";
import {
  notifyActionFailure,
  runActionWithFeedback,
} from "../../shared/utils/actionFeedback";
import { useLibraryStore } from "./libraryStore";
import SongTable from "./SongTable";
import "./AlbumDetails.css";

export default function AlbumDetails({
  scrollRef,
}: {
  scrollRef?: RefObject<HTMLElement | null>;
}) {
  const selectedAlbum = useUiStore((s) => s.selectedAlbum);
  const setSelectedAlbum = useUiStore((s) => s.setSelectedAlbum);
  const setSelectedArtist = useUiStore((s) => s.setSelectedArtist);
  const artists = useLibraryStore((s) => s.artists);
  const [albumTracks, setAlbumTracks] = useState<Track[]>([]);

  const { artworkUrl } = useArtwork(selectedAlbum?.artwork_track_id || null, {
    size: 768,
  });

  // Fetch tracks from the backend whenever the selected album changes.
  // This avoids filtering all 1000+ tracks in the frontend store.
  useEffect(() => {
    if (!selectedAlbum) {
      setAlbumTracks([]);
      return;
    }
    getAlbumTracks(selectedAlbum.name, selectedAlbum.artist)
      .then(setAlbumTracks)
      .catch((err) => {
        notifyActionFailure(err, "Couldn't load tracks for this album.");
        console.error("Failed to load album tracks:", err);
      });
  }, [selectedAlbum?.name, selectedAlbum?.artist]);

  const totalDuration = useMemo(() => {
    const totalSecs = albumTracks.reduce((acc, t) => acc + t.duration_secs, 0);
    const mins = Math.floor(totalSecs / 60);
    const secs = Math.round(totalSecs % 60);
    return `${mins} min ${secs} sec`;
  }, [albumTracks]);

  if (!selectedAlbum) return null;

  const handlePlayAll = () =>
    runActionWithFeedback(
      async () => {
        if (albumTracks.length === 0) return;
        await playTracksAtomic(
          albumTracks.map(({ id }) => id),
          0,
          false,
        );
      },
      { failureMessage: `Couldn't play album "${selectedAlbum.name}".` },
    );

  const handleShuffle = () =>
    runActionWithFeedback(
      async () => {
        if (albumTracks.length === 0) return;
        const startIndex = Math.floor(Math.random() * albumTracks.length);
        await playTracksAtomic(
          albumTracks.map(({ id }) => id),
          startIndex,
          true,
        );
      },
      { failureMessage: `Couldn't shuffle album "${selectedAlbum.name}".` },
    );

  const handleArtistClick = () => {
    if (!selectedAlbum) return;
    const artist = artists.find(
      (candidate) => candidate.name === selectedAlbum.artist,
    );
    if (artist) setSelectedArtist(artist);
  };

  return (
    <div className="album-details animate-fade-in">
      {artworkUrl && (
        <div className="album-backdrop">
          <img src={artworkUrl} alt="" className="album-backdrop-img" />
          <div className="album-backdrop-overlay"></div>
        </div>
      )}

      <div className="album-content-wrapper">
        <button
          type="button"
          className="back-btn"
          onClick={() => setSelectedAlbum(null)}
        >
          <ArrowLeft size={20} />
          <span>Back to Albums</span>
        </button>

        <div className="album-details-header">
          <div className="album-details-art-container">
            {artworkUrl ? (
              <img
                src={artworkUrl}
                alt={selectedAlbum.name}
                className="album-details-art"
              />
            ) : (
              <div className="album-details-art-placeholder">
                <Disc size={64} className="text-tertiary" />
              </div>
            )}
          </div>

          <div className="album-details-info">
            <span className="album-details-type">Album</span>
            <h1 className="album-details-title">{selectedAlbum.name}</h1>

            <div className="album-details-meta">
              <button
                type="button"
                className="album-details-artist"
                onClick={handleArtistClick}
              >
                {selectedAlbum.artist}
              </button>
              {selectedAlbum.year && (
                <>
                  <span className="meta-separator">•</span>
                  <span>{selectedAlbum.year}</span>
                </>
              )}
              <span className="meta-separator">•</span>
              <span>
                {albumTracks.length} songs, {totalDuration}
              </span>
            </div>

            <div className="album-details-actions">
              <button
                type="button"
                className="btn btn-primary"
                onClick={handlePlayAll}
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
                onClick={handleShuffle}
              >
                <Shuffle size={20} />
                Shuffle
              </button>
            </div>
          </div>
        </div>

        <div className="album-details-tracks">
          <SongTable
            tracks={albumTracks}
            hideArtwork={true}
            hideAlbumColumn={true}
            scrollRef={scrollRef}
          />
        </div>
      </div>
    </div>
  );
}
