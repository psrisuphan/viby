// @vitest-environment jsdom

import { cleanup, fireEvent, render } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Track } from "../../shared/types";

const mocks = vi.hoisted(() => ({
  nextTrack: vi.fn(() => Promise.resolve()),
  pausePlayback: vi.fn(() => Promise.resolve()),
}));

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({ setSize: () => Promise.resolve() }),
  LogicalSize: class {},
}));
vi.mock("../../infrastructure/ipc/tauri", () => ({
  nextTrack: mocks.nextTrack,
  pausePlayback: mocks.pausePlayback,
}));
vi.mock("./usePlayerSync", () => ({ usePlayerSync: () => {} }));
vi.mock("./MiniPlayer", () => ({ default: () => null }));
vi.mock("./FullscreenPlayer", () => ({ default: () => null }));

import { useUiStore } from "../../app/state/uiStore";
import MiniApp from "./MiniApp";
import { usePlayerStore } from "./playerStore";
import TheaterApp from "./TheaterApp";

beforeEach(() => {
  mocks.nextTrack.mockClear();
  mocks.pausePlayback.mockClear();
  usePlayerStore.setState({
    currentTrack: { id: "track-1" } as Track,
    isPlaying: true,
  });
});

afterEach(cleanup);

it.each([
  { name: "mini", Window: MiniApp },
  { name: "theater", Window: TheaterApp },
])("supports the advertised shortcuts in the $name window", ({ Window }) => {
  render(<Window />);
  fireEvent.keyDown(document.body, { key: " " });
  expect(mocks.pausePlayback).toHaveBeenCalledTimes(1);
  fireEvent.keyDown(document.body, { key: "ArrowRight", ctrlKey: true });
  expect(mocks.nextTrack).toHaveBeenCalledTimes(1);
  fireEvent.keyDown(document.body, { key: "k", ctrlKey: true });
  expect(useUiStore.getState().isSearchOpen).toBe(false);
});
