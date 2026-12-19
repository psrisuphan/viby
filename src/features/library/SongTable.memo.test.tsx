// @vitest-environment jsdom

import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Track } from "../../shared/types";

const { artworkIds, scrollToIndex, virtualRowsByKey } = vi.hoisted(() => ({
  artworkIds: [] as Array<string | null>,
  scrollToIndex: vi.fn(),
  virtualRowsByKey: new Map<
    string,
    Array<{ index: number; start: number; size: number }>
  >(),
}));

vi.mock("@tanstack/react-virtual", () => ({
  useVirtualizer: ({
    count,
    estimateSize,
  }: {
    count: number;
    estimateSize: () => number;
  }) => {
    const size = estimateSize();
    const key = `${count}:${size}`;
    let virtualItems = virtualRowsByKey.get(key);
    if (!virtualItems || virtualItems.length !== count) {
      virtualItems = Array.from({ length: count }, (_, index) => ({
        index,
        start: index * size,
        size,
      }));
      virtualRowsByKey.set(key, virtualItems);
    }
    return {
      getVirtualItems: () => virtualItems,
      getTotalSize: () => count * size,
      isScrolling: false,
      scrollToIndex,
    };
  },
}));

vi.mock("../../shared/hooks/useArtwork", () => ({
  useArtwork: (trackId: string | null) => {
    artworkIds.push(trackId);
    return { artworkUrl: null };
  },
}));

import SongTable from "./SongTable";

function makeTrack(id: string, title: string): Track {
  return {
    id,
    title,
    artist: "Artist",
    album: "Album",
    album_artist: "Artist",
    genre: "Unknown",
    year: null,
    track_number: null,
    disc_number: null,
    duration_secs: 180,
    file_path: `/music/${id}.flac`,
    file_size: 100,
    replaygain_track_gain: null,
    replaygain_track_peak: null,
    date_added: "2024-01-01T00:00:00Z",
  };
}

afterEach(() => {
  cleanup();
  artworkIds.length = 0;
  virtualRowsByKey.clear();
  scrollToIndex.mockReset();
});

describe("SongTable memoized rows", () => {
  it("only re-renders the row whose props changed", () => {
    render(
      <SongTable tracks={[makeTrack("a", "Apple"), makeTrack("b", "Bravo")]} />,
    );
    artworkIds.length = 0;

    fireEvent.click(screen.getByRole("checkbox", { name: "Select Apple" }));

    expect(artworkIds).toEqual(["a"]);
    expect(
      screen.getByRole<HTMLInputElement>("checkbox", { name: "Select Apple" })
        .checked,
    ).toBe(true);

    artworkIds.length = 0;
    fireEvent.click(screen.getByRole("checkbox", { name: "Select Apple" }));

    expect(artworkIds).toEqual(["a"]);
    expect(
      screen.getByRole<HTMLInputElement>("checkbox", { name: "Select Apple" })
        .checked,
    ).toBe(false);
  });
});
