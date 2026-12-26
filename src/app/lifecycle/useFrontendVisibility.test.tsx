// @vitest-environment jsdom

import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
  emit: undefined as ((event: { payload: boolean }) => void) | undefined,
  getPlaylists: vi.fn(() => Promise.resolve([{ id: "p1", name: "Mix" }])),
  setFrontendVisible: vi.fn((_visible: boolean) => Promise.resolve()),
  clearArtworkCache: vi.fn(),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: (_name: string, handler: typeof mocks.emit) => {
    mocks.emit = handler;
    return Promise.resolve(() => {});
  },
}));
vi.mock("../../infrastructure/ipc/tauri", () => ({
  getPlaylists: mocks.getPlaylists,
  setFrontendVisible: mocks.setFrontendVisible,
}));
vi.mock("../../shared/hooks/useArtwork", () => ({
  clearArtworkCache: mocks.clearArtworkCache,
}));

import { useLibraryStore } from "../../features/library/libraryStore";
import { useFrontendVisibility } from "./useFrontendVisibility";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.clearAllMocks();
});

function changePageVisibility(hidden: boolean) {
  vi.spyOn(document, "hidden", "get").mockReturnValue(hidden);
  act(() => {
    document.dispatchEvent(new Event("visibilitychange"));
  });
}

it("keeps the interface loaded while the window is covered", async () => {
  const { result } = renderHook(() => useFrontendVisibility());
  await act(async () => {});

  changePageVisibility(true);

  expect(result.current.frontendVisible).toBe(true);
  expect(mocks.clearArtworkCache).not.toHaveBeenCalled();
  expect(mocks.setFrontendVisible).toHaveBeenLastCalledWith(false);

  changePageVisibility(false);
  expect(mocks.setFrontendVisible).toHaveBeenLastCalledWith(true);
  expect(mocks.getPlaylists).not.toHaveBeenCalled();
});

it("unloads the interface when the backend hides the window", async () => {
  const { result } = renderHook(() => useFrontendVisibility());
  await act(async () => mocks.emit?.({ payload: false }));

  expect(result.current.frontendVisible).toBe(false);
  expect(mocks.clearArtworkCache).toHaveBeenCalledTimes(1);

  await act(async () => mocks.emit?.({ payload: true }));
  expect(result.current.frontendVisible).toBe(true);
});

it("reloads playlists when the window returns from mini or theater mode", async () => {
  useLibraryStore.setState({ playlists: [] });
  renderHook(() => useFrontendVisibility());
  await act(async () => mocks.emit?.({ payload: false }));
  expect(mocks.getPlaylists).not.toHaveBeenCalled();

  await act(async () => mocks.emit?.({ payload: true }));

  expect(mocks.getPlaylists).toHaveBeenCalledTimes(1);
  expect(useLibraryStore.getState().playlists).toMatchObject([{ name: "Mix" }]);
});
