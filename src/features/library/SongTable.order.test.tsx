// @vitest-environment jsdom

import { cleanup, fireEvent, render, screen } from "@testing-library/react";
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

describe("SongTable source ordering", () => {
  it("renders tracks in the supplied playlist order until the user sorts", () => {
    render(
      <SongTable
        tracks={[makeTrack("z", "Zebra"), makeTrack("a", "Apple")]}
        hideArtwork
      />,
    );

    const list = screen.getByRole("list", { name: "Songs" });
    expect(list.getAttribute("role")).toBe("list");

    const rows = screen.getAllByRole("listitem");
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
      screen
        .getAllByRole("listitem")
        .map((row) => row.querySelector(".col-title")?.textContent);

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
  it("keeps duplicate playlist entries independently selectable and focused when sorted", () => {
    const zebra = makeTrack("z", "Zebra");
    render(
      <SongTable
        tracks={[zebra, makeTrack("a", "Apple"), zebra]}
        entryIds={["first-zebra", "apple", "second-zebra"]}
        hideArtwork
      />,
    );

    const rows = screen.getAllByRole("listitem");
    const secondZebra = rows[2];
    const checked = () =>
      screen
        .getAllByRole<HTMLInputElement>("checkbox")
        .map((checkbox) => checkbox.checked);

    fireEvent.keyDown(secondZebra, { key: " " });
    expect(checked()).toEqual([false, false, true]);
    expect(secondZebra.tabIndex).toBe(0);

    fireEvent.click(
      screen.getByRole("button", { name: "Sort by Title, ascending" }),
    );
    expect(checked()).toEqual([false, false, true]);
    expect(screen.getAllByRole("listitem")[2]).toBe(secondZebra);
    expect(secondZebra.tabIndex).toBe(0);

    fireEvent.click(
      screen.getByRole("button", { name: "Sort by Title, ascending" }),
    );
    expect(checked()).toEqual([false, true, false]);
    expect(screen.getAllByRole("listitem")[1]).toBe(secondZebra);
    expect(secondZebra.tabIndex).toBe(0);

    fireEvent.keyDown(screen.getAllByRole("listitem")[0], {
      key: " ",
      shiftKey: true,
    });
    expect(checked()).toEqual([true, true, false]);
    fireEvent.keyDown(secondZebra, { key: " " });
    expect(checked()).toEqual([true, false, false]);
  });

  it("preserves selection by track ID when entry IDs are omitted", () => {
    render(
      <SongTable
        tracks={[makeTrack("z", "Zebra"), makeTrack("a", "Apple")]}
        hideArtwork
      />,
    );

    const zebra = screen.getByRole<HTMLInputElement>("checkbox", {
      name: "Select Zebra",
    });
    fireEvent.click(zebra);
    fireEvent.click(
      screen.getByRole("button", { name: "Sort by Title, ascending" }),
    );
    expect(zebra.checked).toBe(true);
    expect(
      screen.getByRole<HTMLInputElement>("checkbox", { name: "Select Apple" })
        .checked,
    ).toBe(false);
    fireEvent.click(zebra);
    expect(zebra.checked).toBe(false);
  });
});
