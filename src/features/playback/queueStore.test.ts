import { describe, expect, it } from "vitest";
import type { QueuePayload, Track } from "../../shared/types";
import { mergeQueuePayload } from "./queueStore";

function track(id: string): Track {
  return {
    id,
    title: id,
    artist: "Artist",
    album: "Album",
    album_artist: "Artist",
    genre: "Genre",
    year: null,
    track_number: null,
    disc_number: null,
    duration_secs: 180,
    file_path: `/music/${id}.mp3`,
    file_size: 0,
    date_added: "2024-01-01T00:00:00Z",
  };
}

describe("mergeQueuePayload", () => {
  const current = {
    tracks: [track("old")],
    entryIds: [41],
    currentIndex: 3,
  };
  const incoming: QueuePayload = {
    tracks: [track("new")],
    entry_ids: [42],
    current_index: 1,
    revision: 9,
  };

  it("uses the incoming payload directly when both portions apply", () => {
    expect(
      mergeQueuePayload(current, incoming, {
        applyQueue: true,
        applyCursor: true,
      }),
    ).toBe(incoming);
  });

  it("keeps the newer cursor while applying snapshot tracks", () => {
    expect(
      mergeQueuePayload(current, incoming, {
        applyQueue: true,
        applyCursor: false,
      }),
    ).toEqual({
      tracks: incoming.tracks,
      entry_ids: incoming.entry_ids,
      current_index: 3,
      revision: 9,
    });
  });

  it("keeps newer tracks while applying a cursor update", () => {
    expect(
      mergeQueuePayload(current, incoming, {
        applyQueue: false,
        applyCursor: true,
      }),
    ).toEqual({
      tracks: current.tracks,
      entry_ids: current.entryIds,
      current_index: 1,
      revision: 9,
    });
  });

  it("keeps entry IDs paired with tracks when only the cursor applies", () => {
    const merged = mergeQueuePayload(current, incoming, {
      applyQueue: false,
      applyCursor: true,
    });
    expect(merged.entry_ids).toHaveLength(merged.tracks.length);
    expect(merged.entry_ids).toEqual(current.entryIds);
    expect(merged.tracks).toEqual(current.tracks);
  });
});
