// @vitest-environment jsdom
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
  getPlaylistEntries: vi.fn(),
  renamePlaylist: vi.fn(),
}));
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
vi.mock("../../infrastructure/ipc/tauri", () => mocks);
vi.mock("../../shared/components/CustomScrollbar", () => ({
  default: () => null,
}));
vi.mock("../library/FolderManagementModal", () => ({ default: () => null }));
vi.mock("../library/SongTable", () => ({ default: () => null }));

import Sidebar from "../../app/layout/Sidebar";
import { useUiStore } from "../../app/state/uiStore";
import type { Playlist } from "../../shared/types";
import { useLibraryStore } from "../library/libraryStore";
import PlaylistView from "./PlaylistView";
import RenamePlaylistDialog from "./RenamePlaylistDialog";

const playlist: Playlist = {
  id: "p",
  name: "Road Trip",
  track_count: 0,
  created_at: "",
  updated_at: "",
};
const nameInput = () =>
  screen.getByRole<HTMLInputElement>("textbox", { name: "Playlist name" });
const submit = () =>
  screen.getByRole<HTMLButtonElement>("button", { name: "Rename" });

beforeEach(() => {
  vi.resetAllMocks();
  // jsdom has no layout, and dialogs only focus elements that have a box.
  vi.spyOn(HTMLElement.prototype, "getClientRects").mockReturnValue([
    { width: 1, height: 1 } as DOMRect,
  ] as unknown as DOMRectList);
  mocks.getPlaylistEntries.mockResolvedValue([]);
  mocks.renamePlaylist.mockResolvedValue(undefined);
  useLibraryStore.setState({ playlists: [playlist] });
  useUiStore.setState({ activeSection: "home", activePlaylist: null });
});
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("RenamePlaylistDialog", () => {
  it("prefills and selects the name, and only accepts a real change", async () => {
    const onClose = vi.fn();
    render(<RenamePlaylistDialog playlist={playlist} onClose={onClose} />);
    const input = nameInput();
    expect(document.activeElement).toBe(input);
    expect(input.value).toBe("Road Trip");
    expect([input.selectionStart, input.selectionEnd]).toEqual([0, 9]);

    expect(submit().disabled).toBe(true);
    for (const value of ["   ", " Road Trip "]) {
      fireEvent.change(input, { target: { value } });
      expect(submit().disabled).toBe(true);
    }

    fireEvent.change(input, { target: { value: "  Chill " } });
    await act(async () => fireEvent.click(submit()));
    expect(mocks.renamePlaylist).toHaveBeenCalledExactlyOnceWith("p", "Chill");
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("stays open with the reason when the rename fails", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    mocks.renamePlaylist.mockRejectedValue(
      new Error('A playlist named "Chill" already exists'),
    );
    const onClose = vi.fn();
    render(<RenamePlaylistDialog playlist={playlist} onClose={onClose} />);
    fireEvent.change(nameInput(), { target: { value: "Chill" } });
    await act(async () => fireEvent.click(submit()));

    expect(screen.getByRole("alert").textContent).toContain("already exists");
    expect(onClose).not.toHaveBeenCalled();
    expect(nameInput().value).toBe("Chill");
    expect(submit().disabled).toBe(false);
  });
});

describe("rename entry points", () => {
  it.each([{ key: "ContextMenu" }, { key: "F10", shiftKey: true }])(
    "opens from the sidebar with the keyboard ($key)",
    async (keys) => {
      render(<Sidebar />);
      const item = screen.getByRole("button", { name: "Road Trip" });
      fireEvent.keyDown(item, keys);
      expect(
        screen.getByRole("menu", { name: "Playlist actions" }),
      ).toBeTruthy();
      fireEvent.click(
        screen.getByRole("menuitem", { name: "Rename Playlist..." }),
      );
      fireEvent.change(nameInput(), { target: { value: "Chill" } });
      await act(async () => fireEvent.click(submit()));

      expect(screen.queryByRole("dialog")).toBeNull();
      expect(screen.getByRole("button", { name: "Chill" })).toBeTruthy();
    },
  );

  it("renames the open playlist from its options menu", async () => {
    useUiStore.setState({
      activeSection: "playlist",
      activePlaylist: playlist,
    });
    render(<PlaylistView />);
    await act(async () => {});
    fireEvent.click(screen.getByRole("button", { name: "Playlist Options" }));
    fireEvent.click(
      screen.getByRole("menuitem", { name: "Rename Playlist..." }),
    );
    fireEvent.change(nameInput(), { target: { value: "Chill" } });
    await act(async () => fireEvent.click(submit()));

    expect(screen.queryByRole("dialog")).toBeNull();
    expect(
      screen.getByRole("heading", { level: 1, name: "Chill" }),
    ).toBeTruthy();
  });
});
