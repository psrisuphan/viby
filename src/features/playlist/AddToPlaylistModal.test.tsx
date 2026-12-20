// @vitest-environment jsdom
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Playlist, Track } from "../../shared/types";
import { useLibraryStore } from "../library/libraryStore";
import AddToPlaylistModal from "./AddToPlaylistModal";

const mocks = vi.hoisted(() => ({
  addToSavedPlaylist: vi.fn(),
  createSavedPlaylist: vi.fn(),
  addToast: vi.fn(),
}));
vi.mock("./playlistMutations", () => ({
  addToSavedPlaylist: mocks.addToSavedPlaylist,
  createSavedPlaylist: mocks.createSavedPlaylist,
}));
vi.mock("../../shared/state/toastStore", () => ({
  useToastStore: (
    selector: (state: { addToast: typeof mocks.addToast }) => unknown,
  ) => selector({ addToast: mocks.addToast }),
}));
vi.mock("../../shared/components/CustomScrollbar", () => ({
  default: () => null,
}));

function pending<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

const playlist = { id: "p", name: "Test List", track_count: 0 } as Playlist;
const track = (id: string) => ({ id, title: id, artist: "artist" }) as Track;

function Host() {
  const [id, setId] = useState("A");
  return (
    <>
      <button type="button" onClick={() => setId("B")}>
        Open B
      </button>
      {id && <AddToPlaylistModal track={track(id)} onClose={() => setId("")} />}
    </>
  );
}

beforeEach(() => {
  vi.clearAllMocks();
  useLibraryStore.setState({ playlists: [playlist] });
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("AddToPlaylistModal async state", () => {
  it("a completed playlist request cannot close a newer dialog", async () => {
    const request = pending<void>();
    mocks.addToSavedPlaylist.mockReturnValue(request.promise);
    render(<Host />);
    fireEvent.click(screen.getByText("Test List"));
    fireEvent.click(screen.getByLabelText("Close add to playlist"));
    fireEvent.click(screen.getByText("Open B"));
    expect(screen.queryByText("B")).toBeTruthy();
    await act(async () => request.resolve());
    expect(screen.queryByText("B")).toBeTruthy();
  });

  it("locks playlist buttons against double submit while pending", async () => {
    const request = pending<void>();
    mocks.addToSavedPlaylist.mockReturnValue(request.promise);
    render(<Host />);
    const button = screen.getByText("Test List").closest("button");
    if (!button) throw new Error("expected playlist button");
    fireEvent.click(button);
    expect((button as HTMLButtonElement).disabled).toBe(true);
    fireEvent.click(button);
    expect(mocks.addToSavedPlaylist).toHaveBeenCalledTimes(1);
    await act(async () => request.resolve());
    expect(mocks.addToast).toHaveBeenCalledWith(
      "Added to Test List",
      "success",
    );
    expect(screen.queryByText("A")).toBeNull();
  });

  it("retry after create-then-add partial failure reuses the created playlist", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    const created = {
      id: "new",
      name: "New List",
      track_count: 0,
    } as Playlist;
    mocks.createSavedPlaylist.mockResolvedValue(created);
    mocks.addToSavedPlaylist
      .mockRejectedValueOnce(new Error("add failed"))
      .mockResolvedValue(undefined);
    render(<Host />);
    fireEvent.click(screen.getByText("New Playlist..."));
    fireEvent.change(screen.getByPlaceholderText("Playlist name"), {
      target: { value: "New List" },
    });
    const form = screen.getByPlaceholderText("Playlist name").closest("form");
    if (!form) throw new Error("expected new playlist form");
    fireEvent.submit(form);

    await waitFor(() =>
      expect(mocks.addToast).toHaveBeenCalledWith(
        expect.stringContaining("was created, but adding failed"),
        "error",
      ),
    );
    expect(mocks.createSavedPlaylist).toHaveBeenCalledTimes(1);

    fireEvent.submit(form);
    await waitFor(() =>
      expect(mocks.addToast).toHaveBeenCalledWith(
        "Added to New List",
        "success",
      ),
    );
    expect(mocks.createSavedPlaylist).toHaveBeenCalledTimes(1);
    expect(mocks.addToSavedPlaylist).toHaveBeenCalledTimes(2);
    expect(mocks.addToSavedPlaylist).toHaveBeenLastCalledWith("new", ["A"]);
    expect(screen.queryByText("A")).toBeNull();
  });

  it("changed name after partial failure creates a different playlist", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    mocks.createSavedPlaylist.mockImplementation((name: string) =>
      Promise.resolve({
        id: name === "New List" ? "new" : "other",
        name,
        track_count: 0,
      } as Playlist),
    );
    mocks.addToSavedPlaylist
      .mockRejectedValueOnce(new Error("add failed"))
      .mockResolvedValue(undefined);
    render(<Host />);
    fireEvent.click(screen.getByText("New Playlist..."));
    fireEvent.change(screen.getByPlaceholderText("Playlist name"), {
      target: { value: "New List" },
    });
    const form = screen.getByPlaceholderText("Playlist name").closest("form");
    if (!form) throw new Error("expected new playlist form");
    fireEvent.submit(form);

    await waitFor(() =>
      expect(mocks.addToast).toHaveBeenCalledWith(
        expect.stringContaining("was created, but adding failed"),
        "error",
      ),
    );
    expect(mocks.createSavedPlaylist).toHaveBeenCalledTimes(1);
    expect(mocks.createSavedPlaylist).toHaveBeenLastCalledWith("New List");

    fireEvent.change(screen.getByPlaceholderText("Playlist name"), {
      target: { value: "Other List" },
    });
    fireEvent.submit(form);

    await waitFor(() =>
      expect(mocks.addToast).toHaveBeenCalledWith(
        "Added to Other List",
        "success",
      ),
    );
    expect(mocks.createSavedPlaylist).toHaveBeenCalledTimes(2);
    expect(mocks.createSavedPlaylist).toHaveBeenLastCalledWith("Other List");
    expect(mocks.addToSavedPlaylist).toHaveBeenCalledTimes(2);
    expect(mocks.addToSavedPlaylist).toHaveBeenLastCalledWith("other", ["A"]);
    expect(screen.queryByText("A")).toBeNull();
  });

  it("retry binding is cleared when the tracked songs change", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    const created = {
      id: "new",
      name: "New List",
      track_count: 0,
    } as Playlist;
    mocks.createSavedPlaylist.mockResolvedValue(created);
    mocks.addToSavedPlaylist
      .mockRejectedValueOnce(new Error("add failed"))
      .mockResolvedValue(undefined);
    const { rerender } = render(
      <AddToPlaylistModal track={track("A")} onClose={() => {}} />,
    );
    fireEvent.click(screen.getByText("New Playlist..."));
    fireEvent.change(screen.getByPlaceholderText("Playlist name"), {
      target: { value: "New List" },
    });
    const form = screen.getByPlaceholderText("Playlist name").closest("form");
    if (!form) throw new Error("expected new playlist form");
    fireEvent.submit(form);

    await waitFor(() =>
      expect(mocks.addToast).toHaveBeenCalledWith(
        expect.stringContaining("was created, but adding failed"),
        "error",
      ),
    );
    expect(mocks.createSavedPlaylist).toHaveBeenCalledTimes(1);

    rerender(<AddToPlaylistModal track={track("B")} onClose={() => {}} />);
    expect(screen.queryByPlaceholderText("Playlist name")).toBeNull();

    fireEvent.click(screen.getByText("New Playlist..."));
    fireEvent.change(screen.getByPlaceholderText("Playlist name"), {
      target: { value: "New List" },
    });
    const formB = screen.getByPlaceholderText("Playlist name").closest("form");
    if (!formB) throw new Error("expected new playlist form");
    fireEvent.submit(formB);

    await waitFor(() =>
      expect(mocks.addToast).toHaveBeenCalledWith(
        "Added to New List",
        "success",
      ),
    );
    // Same name, but a new session: the playlist created for track A must
    // not be reused for track B.
    expect(mocks.createSavedPlaylist).toHaveBeenCalledTimes(2);
    expect(mocks.addToSavedPlaylist).toHaveBeenLastCalledWith("new", ["B"]);
  });
});
