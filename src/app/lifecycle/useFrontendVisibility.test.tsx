// @vitest-environment jsdom

import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
  emit: undefined as ((event: { payload: boolean }) => void) | undefined,
  getPlaylists: vi.fn(() => Promise.resolve([{ id: "p1", name: "Mix" }])),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: (_name: string, handler: typeof mocks.emit) => {
    mocks.emit = handler;
    return Promise.resolve(() => {});
  },
}));
vi.mock("../../infrastructure/ipc/tauri", () => ({
  getPlaylists: mocks.getPlaylists,
  setFrontendVisible: () => Promise.resolve(),
}));

import { useLibraryStore } from "../../features/library/libraryStore";
import { useFrontendVisibility } from "./useFrontendVisibility";

afterEach(cleanup);

it("reloads playlists when the window returns from mini or theater mode", async () => {
  useLibraryStore.setState({ playlists: [] });
  renderHook(() => useFrontendVisibility());
  await act(async () => mocks.emit?.({ payload: false }));
  expect(mocks.getPlaylists).not.toHaveBeenCalled();

  await act(async () => mocks.emit?.({ payload: true }));

  expect(mocks.getPlaylists).toHaveBeenCalledTimes(1);
  expect(useLibraryStore.getState().playlists).toMatchObject([{ name: "Mix" }]);
});
