import { getPlaylists } from "../../infrastructure/ipc/tauri";
import type { Playlist } from "../../shared/types";
import { useLibraryStore } from "../library/libraryStore";

type PlaylistReadToken = Readonly<{
  /** Monotonic read identifier; newer reads supersede older in-flight ones. */
  readId: number;
  /** Playlist mutation revision captured when the read started. */
  mutationRevision: number;
}>;

export type PlaylistListSnapshot = {
  token: PlaylistReadToken;
  playlists: Playlist[];
};

type PlaylistListAcceptResult =
  | { status: "applied"; playlists: Playlist[] }
  | { status: "stale" }
  | { status: "superseded" };

export type PlaylistListRefreshResult = "applied" | "superseded" | "cancelled";

let nextReadId = 0;
let mutationRevision = 0;
let lastAppliedReadId = 0;

export async function readPlaylistList(): Promise<PlaylistListSnapshot> {
  const token: PlaylistReadToken = {
    readId: ++nextReadId,
    mutationRevision,
  };
  const playlists = await getPlaylists();
  return { token, playlists };
}

function acceptPlaylistList(
  snapshot: PlaylistListSnapshot,
): PlaylistListAcceptResult {
  if (snapshot.token.mutationRevision !== mutationRevision) {
    return { status: "stale" };
  }
  if (snapshot.token.readId <= lastAppliedReadId) {
    return { status: "superseded" };
  }
  lastAppliedReadId = snapshot.token.readId;
  return { status: "applied", playlists: snapshot.playlists };
}

export function updatePlaylistList(update?: (rows: Playlist[]) => Playlist[]) {
  ++mutationRevision;
  if (!update) return;
  useLibraryStore.setState(({ playlists }) => ({
    playlists: update(playlists),
  }));
}

/**
 * Reads a playlist snapshot, retries if a mutation invalidated it, and applies
 * the authoritative list exactly once and synchronously with acceptance.
 */
export function applyFreshPlaylistList(
  apply: (playlists: Playlist[]) => void,
  options: { initialSnapshot?: PlaylistListSnapshot; isActive: () => boolean },
): Promise<PlaylistListRefreshResult>;
export function applyFreshPlaylistList(
  apply: (playlists: Playlist[]) => void,
  options?: { initialSnapshot?: PlaylistListSnapshot },
): Promise<"applied" | "superseded">;
export async function applyFreshPlaylistList(
  apply: (playlists: Playlist[]) => void,
  options: {
    initialSnapshot?: PlaylistListSnapshot;
    isActive?: () => boolean;
  } = {},
): Promise<PlaylistListRefreshResult> {
  const isActive = options.isActive ?? (() => true);
  let snapshot = options.initialSnapshot;

  for (;;) {
    snapshot ??= await readPlaylistList();
    if (!isActive()) return "cancelled";

    const result = acceptPlaylistList(snapshot);
    if (result.status === "stale") {
      snapshot = undefined;
      continue;
    }
    if (result.status === "superseded") {
      apply(useLibraryStore.getState().playlists);
      return "superseded";
    }
    apply(result.playlists);
    return "applied";
  }
}

export function refreshPlaylistList(): Promise<"applied" | "superseded"> {
  return applyFreshPlaylistList((playlists) => {
    useLibraryStore.setState({ playlists });
  });
}
