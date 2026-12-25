import { Disc, Info, ListMusic, Mic2, Play, X } from "lucide-react";
import { type KeyboardEvent, type MouseEvent, useState } from "react";
import { createPortal } from "react-dom";
import { useUiStore } from "../../app/state/uiStore";
import { playQueueIndex } from "../../infrastructure/ipc/tauri";
import ContextMenu, {
  type ContextMenuItem,
} from "../../shared/components/ContextMenu";
import {
  type ContextMenuAnchor,
  getKeyboardContextMenuAnchor,
} from "../../shared/components/menuKeyboard";
import type { Track } from "../../shared/types";
import { runActionWithFeedback } from "../../shared/utils/actionFeedback";
import { findTrackAlbum } from "../library/findTrackAlbum";
import { useLibraryStore } from "../library/libraryStore";
import TrackMetadataModal from "../library/TrackMetadataModal";
import AddToPlaylistModal from "../playlist/AddToPlaylistModal";
import { refreshPlaylistList } from "../playlist/playlistList";
import { useQueueStore } from "./queueStore";

interface QueueMenuTarget {
  track: Track;
  index: number;
  entryId: number | undefined;
  /** Left out for the current track, which the queue never removes. */
  onRemove?: () => void;
}

export interface QueueRowMenuProps {
  onContextMenu: (event: MouseEvent<HTMLElement>) => void;
  onKeyDown: (event: KeyboardEvent<HTMLElement>) => void;
}

/** The queue may have changed while the menu was open, so find the entry again. */
function playQueueEntry({ track, index, entryId }: QueueMenuTarget) {
  const { tracks, entryIds } = useQueueStore.getState();
  const current = entryId === undefined ? index : entryIds.indexOf(entryId);
  return tracks[current]?.id === track.id
    ? playQueueIndex(current)
    : Promise.reject(new Error("This queued track is no longer available."));
}

/**
 * Context menu shared by the queue screens. The mini and theater windows have no library view to
 * navigate, and load no library data of their own.
 */
export function useQueueItemMenu({ hasLibrary }: { hasLibrary: boolean }) {
  const [menu, setMenu] = useState<
    | (Omit<ContextMenuAnchor, "returnFocusTo"> & {
        returnFocusTo?: HTMLElement;
        target: QueueMenuTarget;
      })
    | null
  >(null);
  const [playlistTrack, setPlaylistTrack] = useState<Track | null>(null);
  const [infoTrack, setInfoTrack] = useState<Track | null>(null);

  const loadPlaylistsAndAdd = (track: Track) =>
    runActionWithFeedback(
      async () => {
        await refreshPlaylistList();
        setPlaylistTrack(track);
      },
      { failureMessage: "Couldn't load your playlists." },
    );

  // Rows are not focusable themselves, so focus returns to a control inside them.
  const getRowMenuProps = (target: QueueMenuTarget): QueueRowMenuProps => ({
    onContextMenu: (event) => {
      event.preventDefault();
      setMenu({
        x: event.clientX,
        y: event.clientY,
        returnFocusTo:
          event.currentTarget.querySelector<HTMLElement>("button") ?? undefined,
        target,
      });
    },
    onKeyDown: (event) => {
      const anchor = getKeyboardContextMenuAnchor(event);
      if (!anchor) return;
      setMenu({
        ...anchor,
        returnFocusTo: event.target as HTMLElement,
        target,
      });
    },
  });

  const getItems = (target: QueueMenuTarget): ContextMenuItem[] => {
    const { track, onRemove } = target;
    const items: ContextMenuItem[] = [
      {
        label: "Play",
        icon: <Play size={14} />,
        onClick: () =>
          void runActionWithFeedback(() => playQueueEntry(target), {
            failureMessage: "Couldn't play this queued track.",
          }),
      },
    ];
    if (onRemove) {
      items.push({
        label: "Remove from Queue",
        icon: <X size={14} />,
        onClick: onRemove,
      });
    }
    items.push({
      label: "Add to Playlist...",
      icon: <ListMusic size={14} />,
      onClick: () => {
        if (hasLibrary) setPlaylistTrack(track);
        else void loadPlaylistsAndAdd(track);
      },
    });
    if (hasLibrary) {
      const { albums, artists } = useLibraryStore.getState();
      const { setSelectedAlbum, setSelectedArtist } = useUiStore.getState();
      const artist =
        artists.find(({ name }) => name === track.artist) ??
        artists.find(({ name }) => name === track.album_artist);
      const album = findTrackAlbum(albums, track);
      if (artist) {
        items.push({
          label: "Go to Artist",
          icon: <Mic2 size={14} />,
          onClick: () => setSelectedArtist(artist),
        });
      }
      if (album) {
        items.push({
          label: "Go to Album",
          icon: <Disc size={14} />,
          onClick: () => setSelectedAlbum(album),
        });
      }
    }
    items.push({
      label: "Song Info",
      icon: <Info size={14} />,
      onClick: () => setInfoTrack(track),
    });
    return items;
  };

  const queueItemMenu = (
    <>
      {menu && (
        <ContextMenu
          x={menu.x}
          y={menu.y}
          items={getItems(menu.target)}
          onClose={() => setMenu(null)}
          returnFocusTo={menu.returnFocusTo}
        />
      )}
      {/* The queue panel clips fixed descendants, so dialogs render in the body. */}
      {playlistTrack &&
        createPortal(
          <AddToPlaylistModal
            track={playlistTrack}
            onClose={() => setPlaylistTrack(null)}
          />,
          document.body,
        )}
      {infoTrack && (
        <TrackMetadataModal
          track={infoTrack}
          onClose={() => setInfoTrack(null)}
        />
      )}
    </>
  );

  return { getRowMenuProps, queueItemMenu };
}
