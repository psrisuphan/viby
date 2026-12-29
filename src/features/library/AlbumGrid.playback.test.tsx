// @vitest-environment jsdom
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, expect, test, vi } from "vitest";
import { useToastStore } from "../../shared/state/toastStore";
import type { Album, Track } from "../../shared/types";
import { usePlayerStore } from "../playback/playerStore";
import AlbumGrid from "./AlbumGrid";

const mocks = vi.hoisted(() => ({
  getAlbumTracks: vi.fn(),
  playAlbum: vi.fn(),
  addTracksToQueue: vi.fn(),
  addTracksToQueueNext: vi.fn(),
}));
vi.mock("../../infrastructure/ipc/tauri", () => mocks);
vi.mock("../../shared/hooks/useArtwork", () => ({ useArtwork: () => ({}) }));
vi.mock("../../shared/components/ScrollArea", () => ({
  default: ({ children }: { children: ReactNode }) => children,
}));
vi.mock("../../shared/components/CustomScrollbar", () => ({
  default: () => null,
}));
afterEach(cleanup);

function pending<T>() {
  let resolve!: (x: T) => void;
  const promise = new Promise<T>((r) => {
    resolve = r;
  });
  return { promise, resolve };
}

// Regression (A1): pressing album A then B must reach the backend in click
// order. playAlbum captures its transition ticket at IPC ingress, so both
// calls happen synchronously with the clicks and completion order of the
// (now backend-side) track resolution cannot let the older command win.
test("album clicks invoke playAlbum synchronously in click order", async () => {
  const a = pending<void>();
  const b = pending<void>();
  mocks.playAlbum.mockReturnValueOnce(a.promise).mockReturnValueOnce(b.promise);
  mocks.getAlbumTracks.mockResolvedValue([]);

  render(
    <AlbumGrid
      horizontal
      albums={["A", "B"].map(
        (name) => ({ name, artist: "artist", track_count: 1 }) as Album,
      )}
    />,
  );

  fireEvent.click(screen.getByLabelText("Play album A"));
  // A's playAlbum IPC is already issued before anything resolves.
  expect(mocks.playAlbum.mock.calls).toEqual([["A", "artist", false]]);

  fireEvent.click(screen.getByLabelText("Play album B"));
  expect(mocks.playAlbum.mock.calls).toEqual([
    ["A", "artist", false],
    ["B", "artist", false],
  ]);
  // The play path no longer resolves album tracks on the frontend.
  expect(mocks.getAlbumTracks).not.toHaveBeenCalled();

  // Resolving B before A changes nothing: the backend ticket for B was
  // issued after A's, so B supersedes A regardless of completion order.
  await act(async () => b.resolve());
  await act(async () => a.resolve());
  expect(mocks.playAlbum.mock.calls.map((args) => args[0])).toEqual(["A", "B"]);
  expect(mocks.getAlbumTracks).not.toHaveBeenCalled();
});

test("the grid menu plays an album directly with no loaded song", () => {
  const album = { name: "Quiet", artist: "Ada", track_count: 1 } as Album;
  render(<AlbumGrid horizontal albums={[album]} />);
  fireEvent.contextMenu(screen.getByText("Quiet"));
  expect(
    screen.getAllByRole("menuitem").map((item) => item.textContent),
  ).toEqual(["Play", "Album Info"]);
  fireEvent.click(screen.getByRole("menuitem", { name: "Play" }));
  expect(mocks.playAlbum).toHaveBeenLastCalledWith("Quiet", "Ada", false);
});

test("a stopped player rejects a pending album edit without a success toast", async () => {
  const album = { name: "Quiet", artist: "Ada", track_count: 1 } as Album;
  const tracks = pending<Track[]>();
  mocks.getAlbumTracks.mockReturnValueOnce(tracks.promise);
  mocks.addTracksToQueueNext.mockRejectedValueOnce({
    kind: "Other",
    message: "Playback changed. Queue unchanged.",
  });
  usePlayerStore.setState({ currentTrack: { id: "playing" } as Track });
  render(<AlbumGrid horizontal albums={[album]} />);
  fireEvent.contextMenu(screen.getByText("Quiet"));
  fireEvent.click(screen.getByRole("menuitem", { name: "Play Next" }));
  await act(async () => {
    usePlayerStore.setState({ currentTrack: null });
    tracks.resolve([{ id: "queued" } as Track]);
  });
  expect(mocks.addTracksToQueueNext).toHaveBeenCalledWith(["queued"]);
  expect(useToastStore.getState().toasts).toEqual([
    expect.objectContaining({
      type: "error",
      message: expect.stringContaining("Queue unchanged."),
    }),
  ]);
});
