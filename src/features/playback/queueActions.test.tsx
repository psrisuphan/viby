// @vitest-environment jsdom

import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Album, Artist, Track } from "../../shared/types";

const mocks = vi.hoisted(() => ({
  clearHistory: vi.fn(() => Promise.resolve()),
  clearQueue: vi.fn(() => Promise.resolve()),
  clearUpNext: vi.fn(() => Promise.resolve()),
  getPlaylists: vi.fn(() => Promise.resolve([{ id: "p1", name: "Mix" }])),
  playQueueIndex: vi.fn(() => Promise.resolve()),
  removeQueueEntry: vi.fn(() => Promise.resolve()),
}));

vi.mock("../../infrastructure/ipc/tauri", () => mocks);
vi.mock("../../shared/hooks/useArtwork", () => ({
  useArtwork: () => ({ artworkUrl: null }),
}));
vi.mock("../../shared/components/CustomScrollbar", () => ({
  default: () => null,
}));
vi.mock("./VisualizerSeekBar", () => ({ default: () => null }));
vi.mock("../../app/lifecycle/useWindowActive", () => ({
  useWindowActive: () => true,
}));
vi.mock("@tanstack/react-virtual", () => ({
  useVirtualizer: ({ count }: { count: number }) => ({
    getVirtualItems: () =>
      Array.from({ length: count }, (_, index) => ({
        index,
        start: index * 52,
        size: 52,
      })),
    getTotalSize: () => count * 52,
    isScrolling: false,
  }),
}));

import { useUiStore } from "../../app/state/uiStore";
import { useToastStore } from "../../shared/state/toastStore";
import { useLibraryStore } from "../library/libraryStore";
import FullscreenPlayer from "./FullscreenPlayer";
import { usePlayerStore } from "./playerStore";
import QueuePanel from "./QueuePanel";
import { useQueueStore } from "./queueStore";

function track(id: string): Track {
  return {
    id,
    title: `Song ${id}`,
    artist: `Artist ${id}`,
    album: `Album ${id}`,
    album_artist: `Artist ${id}`,
    file_path: `/music/${id}.flac`,
    duration_secs: 120,
  } as Track;
}

function setQueue(ids: string[], entryIds: number[], currentIndex: number) {
  useQueueStore.setState({
    tracks: ids.map(track),
    entryIds,
    currentIndex,
    revision: 1,
  });
}

/** The queue row that shows a track; the row itself carries the menu handlers. */
function row(id: string) {
  const element = screen
    .getByRole("button", { name: `Play Song ${id}` })
    .closest<HTMLElement>(".queue-item, .fs-queue-item");
  if (!element) throw new Error(`expected a queue row for ${id}`);
  return element;
}

const menuLabels = () =>
  screen.getAllByRole("menuitem").map((item) => item.textContent);

const chooseItem = (name: string) =>
  fireEvent.click(screen.getByRole("menuitem", { name }));

const historyToggle = () =>
  screen.getByRole("button", { name: /Previously Played/ });

beforeEach(() => {
  for (const mock of Object.values(mocks)) mock.mockClear();
  window.matchMedia = vi.fn().mockImplementation((query: string) => ({
    matches: false,
    media: query,
    addEventListener: () => {},
    removeEventListener: () => {},
  }));
  // jsdom lays nothing out, and dialogs only focus rendered elements.
  vi.spyOn(HTMLElement.prototype, "getClientRects").mockReturnValue([
    {} as DOMRect,
  ] as unknown as DOMRectList);
  setQueue(["A", "B", "C", "D"], [1, 2, 3, 4], 1);
  usePlayerStore.setState({ currentTrack: track("B"), isPlaying: true });
  useToastStore.setState({ toasts: [] });
  useLibraryStore.setState({
    artists: [{ name: "Artist C" } as Artist],
    albums: [{ name: "Album C", artist: "Artist C" } as Album],
  });
  useUiStore.setState({
    activeSection: "home",
    selectedAlbum: null,
    selectedArtist: null,
  });
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe.each([
  { name: "QueuePanel", ui: <QueuePanel /> },
  { name: "FullscreenPlayer", ui: <FullscreenPlayer onExit={() => {}} /> },
])("$name queue actions", ({ ui }) => {
  it("asks before clearing up next", async () => {
    render(ui);
    const clear = screen.getByRole("button", { name: "Clear up next" });

    fireEvent.click(clear);
    let dialog = screen.getByRole("dialog", { name: "Clear up next?" });
    expect(dialog.textContent).toContain("all upcoming tracks");
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(mocks.clearUpNext).not.toHaveBeenCalled();

    fireEvent.click(clear);
    dialog = screen.getByRole("dialog", { name: "Clear up next?" });
    await act(async () => {
      fireEvent.click(
        within(dialog).getByRole("button", { name: "Clear up next" }),
      );
    });
    expect(mocks.clearUpNext).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("toggles history from a real button beside the clear button", () => {
    render(ui);
    const toggle = historyToggle();
    expect(toggle.tagName).toBe("BUTTON");
    expect(toggle.querySelector("button")).toBeNull();
    expect(toggle.getAttribute("aria-expanded")).toBe("false");

    fireEvent.click(screen.getByRole("button", { name: "Clear history" }));
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));

    fireEvent.click(toggle);
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    expect(row("A")).toBeTruthy();
  });

  it("plays the entry the menu was opened on after the queue shifts", async () => {
    render(ui);
    expect(fireEvent.contextMenu(row("D"))).toBe(false);
    act(() => setQueue(["A", "B", "D"], [1, 2, 4], 1));

    await act(async () => chooseItem("Play"));

    expect(mocks.playQueueIndex).toHaveBeenCalledWith(2);
  });

  it("reports an entry that left the queue instead of playing another", async () => {
    render(ui);
    fireEvent.contextMenu(row("C"));
    act(() => setQueue(["A", "B", "D"], [1, 2, 4], 1));

    chooseItem("Play");

    await waitFor(() =>
      expect(useToastStore.getState().toasts[0]?.message).toContain(
        "no longer available",
      ),
    );
    expect(mocks.playQueueIndex).not.toHaveBeenCalled();
  });

  it("removes upcoming and played entries by identity, never the current one", async () => {
    render(ui);
    fireEvent.contextMenu(row("C"));
    act(() => setQueue(["B", "C", "D"], [2, 3, 4], 0));
    await act(async () => chooseItem("Remove from Queue"));
    expect(mocks.removeQueueEntry).toHaveBeenLastCalledWith(3);

    act(() => setQueue(["A", "B"], [1, 2], 1));
    fireEvent.click(historyToggle());
    fireEvent.contextMenu(row("A"));
    await act(async () => chooseItem("Remove from Queue"));
    expect(mocks.removeQueueEntry).toHaveBeenLastCalledWith(1);

    fireEvent.contextMenu(row("B"));
    expect(menuLabels()).not.toContain("Remove from Queue");
  });

  it.each([{ key: "ContextMenu" }, { key: "F10", shiftKey: true }])(
    "opens from the keyboard with $key and restores focus",
    async (init) => {
      render(ui);
      const remove = screen.getByRole("button", {
        name: "Remove Song C from queue",
      });
      act(() => remove.focus());

      fireEvent.keyDown(remove, init);
      expect(document.activeElement).toBe(
        screen.getByRole("menuitem", { name: "Play" }),
      );

      fireEvent.keyDown(document.activeElement as Element, { key: "Escape" });
      expect(screen.queryByRole("menu")).toBeNull();
      await waitFor(() => expect(document.activeElement).toBe(remove));
    },
  );

  it("shows song info", () => {
    render(ui);
    fireEvent.contextMenu(row("C"));
    chooseItem("Song Info");
    expect(
      screen.getByRole("dialog", { name: "Track details: Song C" }),
    ).toBeTruthy();
  });
});

describe("queue library actions", () => {
  it("offers navigation and playlists in the main window", () => {
    render(<QueuePanel />);
    fireEvent.contextMenu(row("C"));
    expect(menuLabels()).toEqual([
      "Play",
      "Remove from Queue",
      "Add to Playlist...",
      "Go to Artist",
      "Go to Album",
      "Song Info",
    ]);

    chooseItem("Go to Artist");
    expect(useUiStore.getState()).toMatchObject({
      activeSection: "library",
      activeLibraryView: "artists",
      selectedArtist: { name: "Artist C" },
    });

    fireEvent.contextMenu(row("C"));
    chooseItem("Go to Album");
    expect(useUiStore.getState()).toMatchObject({
      activeLibraryView: "albums",
      selectedAlbum: { name: "Album C" },
    });
  });

  it("omits destinations the library does not have", () => {
    render(<QueuePanel />);
    fireEvent.contextMenu(row("D"));
    expect(menuLabels()).toEqual([
      "Play",
      "Remove from Queue",
      "Add to Playlist...",
      "Song Info",
    ]);
  });

  it("opens dialogs outside the panel, which would clip them", () => {
    render(<QueuePanel />);
    const panel = screen.getByRole("complementary");
    fireEvent.contextMenu(row("C"));
    chooseItem("Add to Playlist...");
    const playlistDialog = screen.getByRole("dialog", {
      name: "Add to playlist",
    });
    expect(panel.contains(playlistDialog)).toBe(false);
    fireEvent.click(
      screen.getByRole("button", { name: "Close add to playlist" }),
    );

    fireEvent.click(screen.getByRole("button", { name: "Clear All" }));
    expect(panel.contains(screen.getByRole("dialog"))).toBe(false);
  });

  it.each([
    { name: "mini", ui: <QueuePanel compact /> },
    { name: "theater", ui: <FullscreenPlayer onExit={() => {}} /> },
  ])(
    "adds to playlists but does not navigate in the $name window",
    async ({ ui }) => {
      useLibraryStore.setState({ playlists: [] });
      render(ui);
      fireEvent.contextMenu(row("C"));
      expect(menuLabels()).toEqual([
        "Play",
        "Remove from Queue",
        "Add to Playlist...",
        "Song Info",
      ]);

      // This window never loaded the library, so the list is read on demand.
      await act(async () => chooseItem("Add to Playlist..."));
      const dialog = screen.getByRole("dialog", { name: "Add to playlist" });
      expect(within(dialog).getByRole("button", { name: /Mix/ })).toBeTruthy();
      fireEvent.click(
        screen.getByRole("button", { name: "Close add to playlist" }),
      );

      mocks.getPlaylists.mockRejectedValueOnce(new Error("busy"));
      fireEvent.contextMenu(row("C"));
      await act(async () => chooseItem("Add to Playlist..."));
      expect(screen.queryByRole("dialog")).toBeNull();
      expect(useToastStore.getState().toasts[0]?.message).toContain(
        "Couldn't load your playlists.",
      );
    },
  );
});

it("closes only the menu, not theater mode, on Escape", () => {
  const onExit = vi.fn();
  render(<FullscreenPlayer onExit={onExit} />);
  fireEvent.contextMenu(row("C"));
  fireEvent.keyDown(document.activeElement as Element, { key: "Escape" });
  expect(screen.queryByRole("menu")).toBeNull();
  expect(onExit).not.toHaveBeenCalled();
});
