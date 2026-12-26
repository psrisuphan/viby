// @vitest-environment jsdom
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from "@testing-library/react";
import {
  type ComponentType,
  lazy,
  type RefObject,
  Suspense,
  useMemo,
  useState,
} from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Album, Artist } from "../../shared/types";

vi.mock("../../infrastructure/ipc/tauri", () => ({}));
vi.mock("../../shared/hooks/useArtwork", () => ({
  useArtwork: () => ({ artworkUrl: null }),
}));

import { useUiStore } from "../../app/state/uiStore";
import AlbumGrid from "./AlbumGrid";
import AlbumList from "./AlbumList";
import ArtistList from "./ArtistList";

const albums = Array.from(
  { length: 200 },
  (_, i): Album => ({
    name: `Album ${i}`,
    artist: "Artist",
    year: null,
    track_count: 1,
    artwork_track_id: null,
  }),
);
const artists = Array.from(
  { length: 200 },
  (_, i): Artist => ({
    name: `Artist ${i}`,
    album_count: 1,
    track_count: 1,
  }),
);

type ScrollRef = RefObject<HTMLElement | null>;
let width = 1000;
/** Loads on first use, like the lazy details pages. */
let Details: ComponentType<{ scrollRef: ScrollRef }>;

function ArtistPage({ scrollRef }: { scrollRef: ScrollRef }) {
  return useUiStore((s) => s.selectedArtist) ? (
    <AlbumGrid albums={albums} scrollRef={scrollRef} />
  ) : (
    <p>Details</p>
  );
}

/** Same shape as LibraryView: one scroller shared by lists and details. */
function Harness({ query = "" }: { query?: string }) {
  const [scroller, setScroller] = useState<HTMLElement | null>(null);
  const scrollRef = useMemo(() => ({ current: scroller }), [scroller]);
  const { activeLibraryView, albumViewMode, selectedAlbum, selectedArtist } =
    useUiStore();
  const shownAlbums = useMemo(
    () => albums.filter(({ name }) => name.includes(query)),
    [query],
  );
  return (
    <div data-testid="scroller" ref={setScroller}>
      {scroller && (
        <Suspense fallback={null}>
          {selectedAlbum || selectedArtist ? (
            <Details scrollRef={scrollRef} />
          ) : activeLibraryView === "artists" ? (
            <ArtistList artists={artists} scrollRef={scrollRef} />
          ) : albumViewMode === "list" ? (
            <AlbumList albums={shownAlbums} scrollRef={scrollRef} />
          ) : (
            <AlbumGrid albums={shownAlbums} scrollRef={scrollRef} />
          )}
        </Suspense>
      )}
    </div>
  );
}

const scroller = () => screen.getByTestId("scroller");
const scrollTo = (top: number) => {
  scroller().scrollTop = top;
  fireEvent.scroll(scroller());
};
const ui = () => useUiStore.getState();
const step = (change: () => void) => act(async () => change());
const openAlbum = () => step(() => ui().setSelectedAlbum(albums[0]));
const closeAlbum = () => step(() => ui().setSelectedAlbum(null));

beforeEach(() => {
  width = 1000;
  vi.stubGlobal(
    "ResizeObserver",
    class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  );
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(
    () => ({ width, height: 600, top: 0, left: 0 }) as DOMRect,
  );
  vi.spyOn(Element.prototype, "clientHeight", "get").mockReturnValue(600);
  vi.spyOn(Element.prototype, "scrollHeight", "get").mockReturnValue(1e6);
  // The virtualizer scrolls the shared element to the top when it mounts.
  HTMLElement.prototype.scrollTo = function (
    this: HTMLElement,
    options?: ScrollToOptions | number,
  ) {
    if (typeof options === "object") this.scrollTop = options.top ?? 0;
  } as typeof HTMLElement.prototype.scrollTo;
  Details = lazy(async () => ({ default: () => <p>Details</p> }));
  ui().setActiveSection("library");
  ui().setActiveLibraryView("albums");
  ui().setAlbumViewMode("grid");
});
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("returning from details", () => {
  it.each(["grid", "list"] as const)(
    "restores the albums %s and shows the rows there",
    async (mode) => {
      ui().setAlbumViewMode(mode);
      render(<Harness />);
      await step(() => scrollTo(2500));
      const visible = screen.getAllByRole("button", { name: /^Open album/ });

      await openAlbum();
      expect(screen.getByText("Details")).toBeTruthy();
      await step(() => scrollTo(0));
      await closeAlbum();

      expect(scroller().scrollTop).toBeCloseTo(2500);
      fireEvent.scroll(scroller());
      expect(
        screen
          .getAllByRole("button", { name: /^Open album/ })
          .map((button) => button.getAttribute("aria-label")),
      ).toEqual(visible.map((button) => button.getAttribute("aria-label")));
    },
  );

  it("restores the artists list", async () => {
    ui().setActiveLibraryView("artists");
    render(<Harness />);
    await step(() => scrollTo(1234));
    await step(() => ui().setSelectedArtist(artists[0]));
    await step(() => scrollTo(0));
    await step(() => ui().setSelectedArtist(null));
    expect(scroller().scrollTop).toBeCloseTo(1234);
  });

  it("keeps the same album on top when the column count changed", async () => {
    render(<Harness />);
    // 1000px fits five columns, 600px fits three.
    const rowHeight = (columns: number) =>
      Math.round((width - (columns - 1) * 16) / columns + 81);
    await step(() => scrollTo(rowHeight(5) * 6));
    await openAlbum();
    width = 600;
    await closeAlbum();
    expect(scroller().scrollTop).toBeCloseTo(rowHeight(3) * 10);
  });
});

describe("positions that must not come back", () => {
  it("ignores a position saved for another filter", async () => {
    const { rerender } = render(<Harness query="1" />);
    await step(() => scrollTo(900));
    await openAlbum();
    rerender(<Harness query="2" />);
    await closeAlbum();
    expect(scroller().scrollTop).toBe(0);
  });

  it("starts at the top after visiting another view", async () => {
    render(<Harness />);
    await step(() => scrollTo(900));
    await openAlbum();
    await step(() => ui().setActiveLibraryView("artists"));
    expect(scroller().scrollTop).toBe(0);
    await step(() => scrollTo(450));
    await step(() => ui().setActiveLibraryView("albums"));
    expect(scroller().scrollTop).toBe(0);
  });

  it("restores once, not again when the view mode is toggled", async () => {
    render(<Harness />);
    await step(() => scrollTo(900));
    await openAlbum();
    await closeAlbum();
    await step(() => ui().setAlbumViewMode("list"));
    expect(scroller().scrollTop).toBe(0);
    await step(() => scrollTo(450));
    await step(() => ui().setAlbumViewMode("grid"));
    expect(scroller().scrollTop).toBe(0);
  });

  it("does not take the artist page's own album grid for the albums view", async () => {
    Details = ArtistPage;
    ui().setSelectedArtist(artists[0]);
    render(<Harness />);
    await step(() => scrollTo(900));
    await openAlbum();
    await closeAlbum();
    expect(scroller().scrollTop).toBe(0);
  });
});

it("measures the grid when albums arrive after an empty library", async () => {
  const { rerender } = render(<Harness query="none" />);
  expect(screen.getByText(/No albums found/)).toBeTruthy();
  await step(() => rerender(<Harness />));
  // Five columns of 187px cards: 40 rows of 268px.
  const grid = scroller().firstElementChild as HTMLElement;
  expect(grid.style.height).toBe(`${40 * 268}px`);
});
