// @vitest-environment jsdom

import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Track } from "../../shared/types";

const { scrollToIndex } = vi.hoisted(() => ({ scrollToIndex: vi.fn() }));

vi.mock("@tanstack/react-virtual", () => ({
  useVirtualizer: ({
    count,
    estimateSize,
  }: {
    count: number;
    estimateSize: () => number;
  }) => {
    const size = estimateSize();
    const virtualItems = Array.from({ length: count }, (_, index) => ({
      index,
      start: index * size,
      size,
    }));
    return {
      getVirtualItems: () => virtualItems,
      getTotalSize: () => count * size,
      isScrolling: false,
      scrollToIndex,
    };
  },
}));

vi.mock("../../shared/hooks/useArtwork", () => ({
  useArtwork: () => ({ artworkUrl: null }),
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

afterEach(cleanup);

const songRows = () => screen.getAllByRole("row").slice(1);
const selected = () =>
  songRows().map((row) => row.getAttribute("aria-selected") === "true");

describe("SongTable source ordering", () => {
  it("renders tracks in the supplied playlist order until the user sorts", () => {
    render(
      <SongTable
        tracks={[makeTrack("z", "Zebra"), makeTrack("a", "Apple")]}
        hideArtwork
      />,
    );

    const rows = songRows();
    expect(
      rows.map((row) => row.querySelector(".col-title")?.textContent),
    ).toEqual(["Zebra", "Apple"]);
  });

  it("cycles a user sort back to the original source order", () => {
    render(
      <SongTable
        tracks={[
          makeTrack("z", "Zebra"),
          makeTrack("a", "Apple"),
          makeTrack("e", "Echo"),
        ]}
        hideArtwork
      />,
    );

    const readTitles = () =>
      songRows().map((row) => row.querySelector(".col-title")?.textContent);

    fireEvent.click(
      screen.getByRole("button", { name: "Sort by Title, ascending" }),
    );
    expect(readTitles()).toEqual(["Apple", "Echo", "Zebra"]);
    fireEvent.click(
      screen.getByRole("button", { name: "Sort by Title, ascending" }),
    );
    expect(readTitles()).toEqual(["Zebra", "Echo", "Apple"]);
    fireEvent.click(
      screen.getByRole("button", { name: "Sort by Title, descending" }),
    );
    expect(readTitles()).toEqual(["Zebra", "Apple", "Echo"]);
  });
});

describe("SongTable row selection", () => {
  it("preserves duplicate entry identity through sorting, selection and removal", () => {
    const zebra = makeTrack("z", "Zebra");
    const playlistRows = [
      { id: "first-zebra", track: zebra },
      { id: "apple", track: makeTrack("a", "Apple") },
      { id: "second-zebra", track: zebra },
    ];
    const { rerender } = render(
      <SongTable playlistRows={playlistRows} hideArtwork />,
    );

    const secondZebra = songRows()[2];

    fireEvent.click(secondZebra);
    expect(selected()).toEqual([false, false, true]);
    expect(secondZebra.tabIndex).toBe(0);

    fireEvent.click(
      screen.getByRole("button", { name: "Sort by Title, ascending" }),
    );
    expect(selected()).toEqual([false, false, true]);
    expect(songRows()[2]).toBe(secondZebra);
    expect(secondZebra.tabIndex).toBe(0);

    fireEvent.click(
      screen.getByRole("button", { name: "Sort by Title, ascending" }),
    );
    expect(selected()).toEqual([false, true, false]);
    expect(songRows()[1]).toBe(secondZebra);
    expect(secondZebra.tabIndex).toBe(0);

    fireEvent.click(songRows()[0], { shiftKey: true });
    expect(selected()).toEqual([true, true, false]);
    fireEvent.click(secondZebra, { ctrlKey: true });
    expect(selected()).toEqual([true, false, false]);

    rerender(<SongTable playlistRows={playlistRows.slice(1)} hideArtwork />);
    expect(selected()).toEqual([false, false]);
    expect(songRows()[0]).toBe(secondZebra);
    expect(secondZebra.tabIndex).toBe(0);
  });

  it("preserves selection by track ID when entry IDs are omitted", () => {
    render(
      <SongTable
        tracks={[makeTrack("z", "Zebra"), makeTrack("a", "Apple")]}
        hideArtwork
      />,
    );

    fireEvent.click(songRows()[0]);
    fireEvent.click(
      screen.getByRole("button", { name: "Sort by Title, ascending" }),
    );
    expect(selected()).toEqual([false, true]);
    fireEvent.click(songRows()[1], { ctrlKey: true });
    expect(selected()).toEqual([false, false]);
  });
});

describe("SongTable context menu", () => {
  it("anchors the keyboard menu to the row without taking shortcuts from child controls", async () => {
    render(<SongTable tracks={[makeTrack("a", "Apple")]} hideArtwork />);
    const row = songRows()[0];
    const playButton = screen.getByRole("button", { name: "Play Apple" });

    playButton.focus();
    expect(fireEvent.keyDown(playButton, { key: "ContextMenu" })).toBe(true);
    expect(screen.queryByRole("menu")).toBeNull();

    row.focus();
    expect(fireEvent.keyDown(row, { key: "F10" })).toBe(true);
    expect(screen.queryByRole("menu")).toBeNull();

    const bounds = vi
      .spyOn(row, "getBoundingClientRect")
      .mockReturnValue(new DOMRect(24, 32, 100, 20));
    try {
      expect(fireEvent.keyDown(row, { key: "F10", shiftKey: true })).toBe(
        false,
      );
      const menu = screen.getByRole("menu", { name: "Song actions" });
      expect(menu.style.left).toBe("24px");
      expect(menu.style.top).toBe("52px");

      const firstItem = screen.getAllByRole("menuitem")[0];
      expect(document.activeElement).toBe(firstItem);
      fireEvent.keyDown(firstItem, { key: "Escape" });

      expect(screen.queryByRole("menu")).toBeNull();
      await waitFor(() => expect(document.activeElement).toBe(row));
      expect(selected()).toEqual([true]);
    } finally {
      bounds.mockRestore();
    }
  });
});
