// @vitest-environment jsdom

import type { DragEndEvent } from "@dnd-kit/core";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Track } from "../../shared/types";

vi.hoisted(() => {
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    value: { getItem: () => null, setItem: () => {}, removeItem: () => {} },
  });
  globalThis.ResizeObserver = class {
    observe() {}
    unobserve() {}
    disconnect() {}
  };
});

const ipc = vi.hoisted(() => ({
  getPlaylistEntries: vi.fn(),
  getPlaylists: vi.fn(),
  removeFromPlaylist: vi.fn(),
  reorderPlaylist: vi.fn(),
  playTracks: vi.fn(),
}));
const drag = vi.hoisted(() => ({
  end: undefined as ((event: DragEndEvent) => void) | undefined,
}));
const scrollToIndex = vi.hoisted(() => vi.fn());

vi.mock("../../infrastructure/ipc/tauri", () => ipc);
vi.mock("@dnd-kit/core", async (importOriginal) => {
  const original = await importOriginal<typeof import("@dnd-kit/core")>();
  return {
    ...original,
    DndContext: (props: React.ComponentProps<typeof original.DndContext>) => {
      drag.end = props.onDragEnd;
      return <original.DndContext {...props} />;
    },
  };
});
vi.mock("@tanstack/react-virtual", () => ({
  useVirtualizer: ({ count }: { count: number }) => ({
    getVirtualItems: () =>
      Array.from({ length: count }, (_, index) => ({
        index,
        start: index * 48,
        size: 48,
      })),
    getTotalSize: () => count * 48,
    isScrolling: false,
    scrollToIndex,
  }),
}));
vi.mock("../../shared/hooks/useArtwork", () => ({
  useArtwork: () => ({ artworkUrl: null }),
}));

import { useUiStore } from "../../app/state/uiStore";
import { useToastStore } from "../../shared/state/toastStore";
import PlaylistView from "./PlaylistView";

const track = (id: string): Track => ({
  id,
  title: `Song ${id}`,
  artist: "Artist",
  album: "Album",
  album_artist: "Artist",
  genre: "",
  year: null,
  track_number: null,
  disc_number: null,
  duration_secs: 180,
  file_path: `/music/${id}.flac`,
  file_size: 1,
  replaygain_track_gain: null,
  replaygain_track_peak: null,
  date_added: "2024-01-01T00:00:00Z",
});

/** The stored playlist: entry IDs, each naming its track by first letter. */
let saved: string[] = [];
const rows = () => screen.getAllByRole("row").slice(1);
const shown = () =>
  rows()
    .map((row) => row.querySelector(".col-title")?.textContent?.slice(-1))
    .join("");
const toasts = () =>
  useToastStore.getState().toasts.map(({ message }) => message);
const settle = () => act(async () => {});

beforeEach(async () => {
  vi.clearAllMocks();
  vi.spyOn(console, "error").mockImplementation(() => {});
  useToastStore.setState({ toasts: [] });
  // "a2" repeats track "a".
  saved = ["a1", "b1", "c1", "a2"];
  ipc.getPlaylists.mockResolvedValue([]);
  ipc.getPlaylistEntries.mockImplementation(async () =>
    saved.map((id, position) => ({ id, track: track(id[0]), position })),
  );
  ipc.removeFromPlaylist.mockImplementation(async (_: string, id: string) => {
    saved = saved.filter((entry) => entry !== id);
  });
  ipc.reorderPlaylist.mockImplementation(async (_: string, ids: string[]) => {
    saved = ids;
  });
  useUiStore.getState().setActivePlaylist({
    id: "P",
    name: "P",
    track_count: 4,
    created_at: "",
    updated_at: "",
  });
  render(<PlaylistView />);
  await screen.findByRole("grid");
  ipc.getPlaylistEntries.mockClear();
});
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

it("removes only the chosen occurrence, at once, from the menu", async () => {
  const table = screen.getByRole("grid");
  fireEvent.contextMenu(rows()[3]);
  fireEvent.click(
    screen.getByRole("menuitem", { name: "Remove from Playlist" }),
  );
  expect(shown()).toBe("abc");
  await settle();
  expect(ipc.removeFromPlaylist.mock.calls).toEqual([["P", "a2"]]);
  expect(shown()).toBe("abc");
  expect(screen.getByRole("grid")).toBe(table);
  expect(toasts()).toEqual(['Removed "Song a" from playlist']);
});

it("removes a multi-selection with Delete and reloads once", async () => {
  fireEvent.click(rows()[0]);
  fireEvent.click(rows()[1], { ctrlKey: true });
  fireEvent.keyDown(rows()[1], { key: "Delete", repeat: true });
  expect(shown()).toBe("abca");
  fireEvent.keyDown(rows()[1], { key: "Delete" });
  expect(shown()).toBe("ca");
  expect(document.activeElement).toBe(rows()[0]);
  await settle();
  expect(ipc.removeFromPlaylist.mock.calls).toEqual([
    ["P", "a1"],
    ["P", "b1"],
  ]);
  expect(ipc.getPlaylistEntries).toHaveBeenCalledTimes(1);
  expect(shown()).toBe("ca");
  expect(scrollToIndex).not.toHaveBeenCalledWith(expect.anything(), {
    align: "center",
  });
  expect(toasts()).toEqual(["Removed 2 songs from playlist"]);
});

it("offers count-aware removal for a multi-selection", () => {
  fireEvent.click(rows()[0]);
  fireEvent.click(rows()[2], { shiftKey: true });
  fireEvent.contextMenu(rows()[1]);
  expect(
    screen.getByRole("menuitem", { name: "Remove 3 Songs from Playlist" }),
  ).toBeTruthy();
});

it("brings back the entries that could not be removed", async () => {
  ipc.removeFromPlaylist.mockRejectedValueOnce(new Error("locked"));
  fireEvent.click(rows()[0]);
  fireEvent.click(rows()[1], { ctrlKey: true });
  fireEvent.keyDown(rows()[1], { key: "Backspace" });
  expect(shown()).toBe("ca");
  await settle();
  expect(shown()).toBe("aca");
  expect(toasts()[0]).toContain("Couldn't remove 1 of 2 songs");
});

it("reorders with Alt+Arrow and keeps focus on the moved row", async () => {
  rows()[0].focus();
  fireEvent.keyDown(rows()[0], { key: "ArrowDown", altKey: true });
  expect(shown()).toBe("baca");
  expect(document.activeElement).toBe(rows()[1]);
  fireEvent.keyDown(rows()[1], { key: "ArrowDown", altKey: true });
  expect(shown()).toBe("bcaa");
  expect(document.querySelector(".song-table-status")?.textContent).toContain(
    "Moved Song a to position 3 of 4",
  );
  await settle();
  expect(ipc.reorderPlaylist.mock.calls).toEqual([
    ["P", ["b1", "a1", "c1", "a2"]],
    ["P", ["b1", "c1", "a1", "a2"]],
  ]);
  expect(shown()).toBe("bcaa");
});

it("reorders by drag and restores the order when saving fails", async () => {
  const drop = (active: string, over: string) =>
    act(() =>
      drag.end?.({
        active: { id: active },
        over: { id: over },
      } as unknown as DragEndEvent),
    );
  drop("a2", "b1");
  expect(shown()).toBe("aabc");
  await settle();
  expect(saved).toEqual(["a1", "a2", "b1", "c1"]);

  ipc.reorderPlaylist.mockRejectedValueOnce(new Error("locked"));
  drop("c1", "a1");
  expect(shown()).toBe("caab");
  await settle();
  expect(shown()).toBe("aabc");
  expect(toasts()[0]).toContain("Couldn't reorder this playlist.");
});

it("saves a reorder only after every removal before it", async () => {
  let finishFirst = () => {};
  ipc.removeFromPlaylist.mockImplementationOnce(
    (_: string, id: string) =>
      new Promise<void>((resolve) => {
        finishFirst = () => {
          saved = saved.filter((entry) => entry !== id);
          resolve();
        };
      }),
  );
  ipc.reorderPlaylist.mockImplementation(async (_: string, ids: string[]) => {
    if (ids.length !== saved.length) throw new Error("entries do not match");
    saved = ids;
  });
  fireEvent.click(rows()[0]);
  fireEvent.click(rows()[1], { ctrlKey: true });
  fireEvent.keyDown(rows()[1], { key: "Delete" });
  fireEvent.keyDown(rows()[0], { key: "ArrowDown", altKey: true });
  expect(shown()).toBe("ac");
  await settle();
  finishFirst();
  await settle();
  expect(saved).toEqual(["a2", "c1"]);
  expect(shown()).toBe("ac");
  expect(toasts()).toEqual(["Removed 2 songs from playlist"]);
});

it("does not reorder while a column sort is active", () => {
  fireEvent.click(screen.getByRole("button", { name: /^Sort by Title/ }));
  fireEvent.keyDown(rows()[0], { key: "ArrowDown", altKey: true });
  expect(shown()).toBe("aabc");
  expect(ipc.reorderPlaylist).not.toHaveBeenCalled();
});
