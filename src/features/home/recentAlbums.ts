import type { Album, Track } from "../../shared/types";

const albumKey = (name: string, artist: string) => `${artist}\u0000${name}`;

/**
 * Albums ordered by their newest track, newest first. Tracks found by one scan
 * share a timestamp, so ties keep the library's album order.
 */
export function recentlyAddedAlbums(
  albums: readonly Album[],
  tracks: readonly Track[],
  limit: number,
): Album[] {
  const newest = new Map<string, string>();
  for (const { album, album_artist, date_added } of tracks) {
    const key = albumKey(album, album_artist);
    // ISO 8601 UTC timestamps sort as text.
    if (date_added > (newest.get(key) ?? "")) newest.set(key, date_added);
  }
  const addedAt = (album: Album) =>
    newest.get(albumKey(album.name, album.artist)) ?? "";
  return [...albums]
    .sort((left, right) => {
      const a = addedAt(left);
      const b = addedAt(right);
      return a === b ? 0 : a > b ? -1 : 1;
    })
    .slice(0, limit);
}
