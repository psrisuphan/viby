// @vitest-environment jsdom
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Playlist } from "../../shared/types";

vi.hoisted(() => {
  const values = new Map<string, string>();
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    value: {
      getItem: (key: string) => values.get(key) ?? null,
      setItem: (key: string, value: string) => values.set(key, value),
      removeItem: (key: string) => values.delete(key),
    },
  });
});
const mocks = vi.hoisted(() => ({
  deletePlaylist: vi.fn(),
}));
vi.mock("../../infrastructure/ipc/tauri", () => ({
  addToPlaylist: vi.fn(),
  addTracksToQueue: vi.fn(),
  createPlaylist: vi.fn(),
  deletePlaylist: mocks.deletePlaylist,
  getPlaylistTracks: vi.fn(),
}));
vi.mock("../../shared/components/CustomScrollbar", () => ({
  default: () => null,
}));
vi.mock("../../features/library/FolderManagementModal", () => ({
  default: () => null,
}));

import { useLibraryStore } from "../../features/library/libraryStore";
import { useUiStore } from "../state/uiStore";
import Sidebar from "./Sidebar";

const playlist = (id: string): Playlist => ({
  id,
  name: id,
  track_count: 1,
  created_at: "",
  updated_at: "",
});
const deferred = <T,>() => {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
};
const select = (id: string | null) =>
  act(() => useUiStore.getState().setActivePlaylist(id ? playlist(id) : null));

beforeEach(() => {
  vi.clearAllMocks();
  useUiStore.getState().setActiveSection("home");
});

afterEach(cleanup);

describe("Sidebar playlist deletion", () => {
  it.each([
    { initial: "A", atCompletion: "B", section: "playlist", active: "B" },
    { initial: "B", atCompletion: "A", section: "home", active: null },
  ])(
    "uses the selection at completion ($initial → $atCompletion)",
    async ({ initial, atCompletion, section, active }) => {
      const deleting = deferred<void>();
      mocks.deletePlaylist.mockReturnValueOnce(deleting.promise);
      useLibraryStore.getState().setPlaylists(["A", "B"].map(playlist));
      const ui = useUiStore.getState();
      ui.setActiveSection("playlist");
      ui.setActivePlaylist(playlist(initial));
      render(<Sidebar />);
      fireEvent.contextMenu(screen.getByRole("button", { name: "A" }));
      fireEvent.click(
        screen.getByRole("menuitem", { name: "Delete Playlist" }),
      );
      const dialog = screen.getByRole("dialog", { name: "Delete Playlist?" });
      fireEvent.click(within(dialog).getByRole("button", { name: "Delete" }));
      await act(async () => {});
      expect(mocks.deletePlaylist).toHaveBeenCalledWith("A");

      select(atCompletion);
      await act(async () => deleting.resolve());

      expect(useLibraryStore.getState().playlists.map(({ id }) => id)).toEqual([
        "B",
      ]);
      expect(useUiStore.getState().activeSection).toBe(section);
      expect(useUiStore.getState().activePlaylist?.id ?? null).toBe(active);
      expect(
        screen.queryByRole("dialog", { name: "Delete Playlist?" }),
      ).toBeNull();
    },
  );
});
