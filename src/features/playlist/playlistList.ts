import { getPlaylists } from "../../infrastructure/ipc/tauri";
import type { Playlist } from "../../shared/types";
import { useLibraryStore } from "../library/libraryStore";

let revision = 0;
let lastRequest = 0;
let acceptedRequest = 0;

export async function readPlaylistList() {
  const request = ++lastRequest;
  const startedAt = revision;
  const playlists = await getPlaylists();
  return { request, startedAt, playlists };
}

type PlaylistSnapshot = Awaited<ReturnType<typeof readPlaylistList>>;

export function wasPlaylistListInvalidated(snapshot: PlaylistSnapshot) {
  return snapshot.startedAt !== revision;
}

export function acceptPlaylistList(snapshot: PlaylistSnapshot) {
  if (
    wasPlaylistListInvalidated(snapshot) ||
    snapshot.request <= acceptedRequest
  )
    return undefined;
  acceptedRequest = snapshot.request;
  return snapshot.playlists;
}

export function updatePlaylistList(update?: (rows: Playlist[]) => Playlist[]) {
  ++revision;
  if (!update) return;
  useLibraryStore.setState(({ playlists }) => ({
    playlists: update(playlists),
  }));
}

export async function refreshPlaylistList() {
  // A committed write may invalidate even a read started by another writer.
  let snapshot: PlaylistSnapshot;
  do {
    snapshot = await readPlaylistList();
  } while (wasPlaylistListInvalidated(snapshot));
  const playlists = acceptPlaylistList(snapshot);
  if (playlists) useLibraryStore.getState().setPlaylists(playlists);
}
