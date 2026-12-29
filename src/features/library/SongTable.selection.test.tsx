// @vitest-environment jsdom

import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Track } from "../../shared/types";

const ipc = vi.hoisted(() => ({
  playTrack: vi.fn(),
  playTracks: vi.fn(),
  addToQueue: vi.fn(),
  addTracksToQueue: vi.fn(),
  addToQueueNext: vi.fn(),
  addTracksToQueueNext: vi.fn(),
  revealTrackInFolder: vi.fn(),
}));

vi.mock("../../infrastructure/ipc/tauri", () => ipc);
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
    scrollToIndex: vi.fn(),
  }),
}));
vi.mock("../../shared/hooks/useArtwork", () => ({
  useArtwork: () => ({ artworkUrl: null }),
}));
vi.mock("../playlist/AddToPlaylistModal", () => ({
  default: ({ tracks }: { tracks: Track[] }) => (
    <input
      aria-label="Playlist name"
      data-tracks={tracks.map(({ id }) => id).join()}
    />
  ),
}));

import { usePlayerStore } from "../playback/playerStore";
import { useQueueStore } from "../playback/queueStore";
import SongTable from "./SongTable";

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
const tracks = ["a", "b", "c", "d"].map(track);

const rows = () => screen.getAllByRole("row").slice(1);
const selected = () =>
  rows().flatMap((row, index) =>
    row.getAttribute("aria-selected") === "true" ? [tracks[index].id] : [],
  );
const toolbar = () => screen.queryByRole("toolbar");
const menuLabels = () =>
  screen.getAllByRole("menuitem").map((item) => item.textContent);

function setPausedAt(currentIndex: number | null) {
  act(() => {
    usePlayerStore.setState({
      currentTrack: currentIndex === null ? null : tracks[currentIndex],
      isPlaying: false,
    });
    useQueueStore.setState({ tracks, currentIndex });
  });
}

beforeEach(() => {
  usePlayerStore.setState(usePlayerStore.getInitialState());
  useQueueStore.setState(useQueueStore.getInitialState());
  vi.clearAllMocks();
  render(<SongTable tracks={tracks} />);
});
afterEach(cleanup);

it("exposes a multi-selectable grid without checkboxes", () => {
  const grid = screen.getByRole("grid", { name: "Songs" });
  expect(grid.getAttribute("aria-multiselectable")).toBe("true");
  expect(grid.getAttribute("aria-rowcount")).toBe("5");
  expect(rows()[0].getAttribute("aria-rowindex")).toBe("2");
  expect(within(rows()[0]).getAllByRole("gridcell")).toHaveLength(6);
  expect(screen.queryByRole("checkbox")).toBeNull();
});

it("selects with click, Ctrl-click and Shift-click", () => {
  fireEvent.click(rows()[0]);
  fireEvent.click(rows()[1]);
  expect(selected()).toEqual(["b"]);
  expect(document.activeElement).toBe(rows()[1]);
  fireEvent.click(rows()[3], { shiftKey: true });
  expect(selected()).toEqual(["b", "c", "d"]);
  fireEvent.click(rows()[2], { ctrlKey: true });
  expect(selected()).toEqual(["b", "d"]);
});

it("does not select from a row's buttons, but does with a modifier", () => {
  fireEvent.click(within(rows()[0]).getByRole("button", { name: /artist/ }));
  fireEvent.click(within(rows()[0]).getByRole("button", { name: /^Play/ }));
  expect(selected()).toEqual([]);
  fireEvent.click(within(rows()[0]).getByRole("button", { name: /artist/ }), {
    ctrlKey: true,
  });
  expect(selected()).toEqual(["a"]);
});

it("moves and extends the selection with the arrow keys", () => {
  fireEvent.click(rows()[1]);
  fireEvent.keyDown(rows()[1], { key: "ArrowDown" });
  expect(selected()).toEqual(["c"]);
  expect(document.activeElement).toBe(rows()[2]);
  fireEvent.keyDown(rows()[2], { key: "ArrowUp", shiftKey: true });
  fireEvent.keyDown(rows()[1], { key: "ArrowUp", shiftKey: true });
  expect(selected()).toEqual(["a", "b", "c"]);
  fireEvent.keyDown(rows()[0], { key: "ArrowDown", shiftKey: true });
  expect(selected()).toEqual(["b", "c"]);
});

it("toggles with Ctrl+Space and lets plain Space bubble unhandled", () => {
  const onKeyDown = vi.fn();
  window.addEventListener("keydown", onKeyDown);
  rows()[0].focus();
  expect(fireEvent.keyDown(rows()[0], { key: " ", ctrlKey: true })).toBe(false);
  expect(selected()).toEqual(["a"]);
  expect(fireEvent.keyDown(rows()[0], { key: " " })).toBe(true);
  expect(onKeyDown).toHaveBeenCalledTimes(2);
  expect(selected()).toEqual(["a"]);
  window.removeEventListener("keydown", onKeyDown);
});

it("selects all with Ctrl+A and clears with Escape", () => {
  rows()[0].focus();
  fireEvent.keyDown(rows()[0], { key: "a", ctrlKey: true });
  expect(selected()).toEqual(["a", "b", "c", "d"]);
  expect(screen.getByRole("status").textContent).toBe("4 songs selected");
  expect(fireEvent.keyDown(rows()[0], { key: "Escape" })).toBe(false);
  expect(selected()).toEqual([]);
  // Nothing to clear: leave Escape to other handlers.
  expect(fireEvent.keyDown(rows()[0], { key: "Escape" })).toBe(true);
});

it("shows the toolbar only for two or more songs, outside the grid", () => {
  fireEvent.click(rows()[0]);
  expect(toolbar()).toBeNull();
  fireEvent.click(rows()[1], { ctrlKey: true });
  expect(toolbar()?.textContent).toContain("2 selected");
  expect(screen.getByRole("grid").contains(toolbar())).toBe(false);
  const buttons = () =>
    within(screen.getByRole("toolbar")).getAllByRole("button");
  expect(buttons().map((button) => button.getAttribute("aria-label"))).toEqual([
    "Play",
    "Add to Playlist",
    "Clear selected songs",
  ]);
  fireEvent.click(buttons()[0]);
  expect(ipc.playTracks).toHaveBeenCalledWith(["a", "b"], 0, false);
  setPausedAt(3);
  expect(screen.queryByRole("button", { name: "Add to Queue" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Play Next" }));
  expect(ipc.addTracksToQueueNext).toHaveBeenCalledWith(["a", "b"]);
  setPausedAt(1);
  fireEvent.click(screen.getByRole("button", { name: "Add to Queue" }));
  expect(ipc.addTracksToQueue).toHaveBeenCalledWith(["a", "b"]);
  fireEvent.click(screen.getByRole("button", { name: "Clear selected songs" }));
  expect(selected()).toEqual([]);
  expect(document.activeElement).toBe(rows()[1]);
});

it("right-click inside a multi-selection acts on every selected song", () => {
  fireEvent.click(rows()[2]);
  fireEvent.click(rows()[0], { ctrlKey: true });
  fireEvent.contextMenu(rows()[2]);
  expect(menuLabels()).toEqual(["Play 2 Songs", "Add 2 Songs to Playlist..."]);
  setPausedAt(1);
  expect(menuLabels()).toEqual([
    "Play 2 Songs",
    "Play 2 Songs Next",
    "Add 2 Songs to Queue",
    "Add 2 Songs to Playlist...",
  ]);
  fireEvent.click(screen.getByRole("menuitem", { name: "Play 2 Songs Next" }));
  expect(ipc.addTracksToQueueNext).toHaveBeenCalledWith(["a", "c"]);
  fireEvent.contextMenu(rows()[0]);
  fireEvent.click(screen.getByRole("menuitem", { name: "Play 2 Songs" }));
  expect(ipc.playTracks).toHaveBeenCalledWith(["a", "c"], 0, false);
});

it("updates a keyboard-opened menu while paused and after the queue ends", () => {
  fireEvent.keyDown(rows()[0], { key: "F10", shiftKey: true });
  expect(menuLabels().slice(0, 2)).toEqual(["Play", "Add to Playlist..."]);
  setPausedAt(1);
  expect(menuLabels().slice(0, 3)).toEqual([
    "Play",
    "Play Next",
    "Add to Queue",
  ]);
  setPausedAt(3);
  expect(menuLabels().slice(0, 3)).toEqual([
    "Play",
    "Play Next",
    "Add to Playlist...",
  ]);
  setPausedAt(null);
  expect(menuLabels().slice(0, 2)).toEqual(["Play", "Add to Playlist..."]);
  expect(menuLabels()).toContain("Song Info");
});

it("right-click outside the selection selects that row", () => {
  fireEvent.click(rows()[0]);
  fireEvent.click(rows()[1], { ctrlKey: true });
  fireEvent.contextMenu(rows()[3]);
  expect(selected()).toEqual(["d"]);
  expect(menuLabels()).toContain("Song Info");
});

it("keeps the selection when a menu or dialog handles the key", () => {
  fireEvent.click(rows()[0]);
  fireEvent.click(rows()[1], { ctrlKey: true });
  fireEvent.contextMenu(rows()[0]);
  fireEvent.keyDown(screen.getAllByRole("menuitem")[0], { key: "Escape" });
  expect(screen.queryByRole("menu")).toBeNull();
  expect(selected()).toEqual(["a", "b"]);

  fireEvent.click(screen.getByRole("button", { name: "Add to Playlist" }));
  const input = screen.getByRole("textbox", { name: "Playlist name" });
  expect(input.dataset.tracks).toBe("a,b");
  fireEvent.keyDown(input, { key: "Escape" });
  expect(fireEvent.keyDown(input, { key: "a", ctrlKey: true })).toBe(true);
  expect(selected()).toEqual(["a", "b"]);
});
