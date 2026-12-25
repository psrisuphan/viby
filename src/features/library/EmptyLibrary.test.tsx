// @vitest-environment jsdom
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

vi.mock("../../infrastructure/ipc/tauri", () => ({}));

import type { Track } from "../../shared/types";
import AlbumGrid from "./AlbumGrid";
import AlbumList from "./AlbumList";
import ArtistList from "./ArtistList";
import { useLibraryStore } from "./libraryStore";

beforeEach(() => {
  vi.stubGlobal(
    "ResizeObserver",
    class {
      observe() {}
      disconnect() {}
    },
  );
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  useLibraryStore.setState(useLibraryStore.getInitialState());
});

it.each([
  ["AlbumGrid", <AlbumGrid key="grid" albums={[]} />],
  ["AlbumList", <AlbumList key="list" albums={[]} />],
  ["ArtistList", <ArtistList key="artists" artists={[]} />],
])("%s offers to add a folder only when the library is empty", (_, view) => {
  useLibraryStore.setState({ isLoaded: true, tracks: [] });
  const { rerender } = render(view);
  expect(screen.getByRole("button", { name: "Add Music Folder" })).toBeTruthy();

  useLibraryStore.setState({ tracks: [{ id: "t" } as Track] });
  rerender(view);
  expect(screen.queryByRole("button", { name: "Add Music Folder" })).toBeNull();
});
