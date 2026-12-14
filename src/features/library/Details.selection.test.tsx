// @vitest-environment jsdom
import { cleanup, render } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import AlbumDetails from "./AlbumDetails";
import ArtistDetails from "./ArtistDetails";

const { ui } = vi.hoisted(() => {
  const item = { name: "Example", artist: "Artist" };
  return { ui: { selectedAlbum: item, selectedArtist: item } };
});

vi.mock("../../app/state/uiStore", () => ({
  useUiStore: (select: (state: typeof ui) => unknown) => select(ui),
}));
vi.mock("./libraryStore", () => ({
  useLibraryStore: () => [],
}));
vi.mock("../../shared/hooks/useArtwork", () => ({
  useArtwork: () => ({ artworkUrl: null }),
}));
vi.mock("../../infrastructure/ipc/tauri", () => ({
  getAlbumTracks: async () => [],
}));
vi.mock("./SongTable", () => ({ default: () => null }));
vi.mock("./AlbumGrid", () => ({ default: () => null }));

afterEach(cleanup);

it.each([
  ["selectedAlbum", AlbumDetails],
  ["selectedArtist", ArtistDetails],
] as const)(
  "can clear and restore %s without changing hook order",
  (key, Details) => {
    const view = render(<Details />);
    expect(view.getByRole("heading", { name: "Example" })).toBeTruthy();
    const selected = ui[key];
    try {
      Object.assign(ui, { [key]: null });
      view.rerender(<Details />);
      expect(view.container.childElementCount).toBe(0);
    } finally {
      ui[key] = selected;
    }
    view.rerender(<Details />);
    expect(view.getByRole("heading", { name: "Example" })).toBeTruthy();
  },
);
