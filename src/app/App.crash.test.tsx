// @vitest-environment jsdom
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({ libraryBroken: false }));

vi.mock("@tauri-apps/api/window", () => ({
  LogicalSize: class {},
  getCurrentWindow: () => ({
    setMinSize: async () => {},
    setFocus: async () => {},
  }),
}));
vi.mock("../infrastructure/ipc/tauri", async (importOriginal) => {
  const original = await importOriginal<Record<string, unknown>>();
  return Object.fromEntries(
    Object.entries(original).map(([name, value]) => [
      name,
      typeof value === "function" ? async () => undefined : value,
    ]),
  );
});
vi.mock("./initialization/initializeBackend", () => ({
  restoreBackendState: async () => {},
}));
vi.mock("../features/library/refreshLibrary", () => ({
  refreshLibrary: async () => {},
}));
vi.mock("../features/playback/usePlayerSync", () => ({
  usePlayerSync: () => {},
}));
vi.mock("./lifecycle/useFrontendVisibility", () => ({
  useFrontendVisibility: () => ({
    frontendVisible: true,
    markFrontendVisible: () => {},
  }),
}));
vi.mock("./layout/Titlebar", () => ({ default: () => null }));
vi.mock("./layout/Sidebar", () => ({ default: () => <nav>Sidebar</nav> }));
vi.mock("../features/playback/PlayerBar", () => ({
  default: () => <div>Player bar</div>,
}));
vi.mock("../features/library/LibraryView", () => ({
  default: () => {
    if (mocks.libraryBroken) throw new Error("library render failed");
    return <div>Library</div>;
  },
}));
vi.mock("../features/playlist/PlaylistView", () => ({
  default: () => <div>Playlist</div>,
}));

import { usePlayerStore } from "../features/playback/playerStore";
import type { Playlist, Track } from "../shared/types";
import App from "./App";
import { useUiStore } from "./state/uiStore";

beforeEach(() => {
  vi.spyOn(console, "error").mockImplementation(() => {});
  vi.stubGlobal("matchMedia", () => ({
    matches: false,
    addEventListener: () => {},
    removeEventListener: () => {},
  }));
  mocks.libraryBroken = true;
  usePlayerStore.setState({ currentTrack: { id: "track-1" } as Track });
  useUiStore.getState().setActiveSection("home");
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

it("keeps the sidebar and player bar when a view breaks and recovers on navigation", async () => {
  await act(async () => {
    render(<App />);
  });
  expect(screen.getByRole("alert").textContent).toContain(
    "This view couldn't be shown",
  );
  expect(screen.getByText("Sidebar")).toBeTruthy();
  expect(screen.getByText("Player bar")).toBeTruthy();

  await act(async () => {
    useUiStore.getState().setActiveSection("playlist");
    useUiStore.getState().setActivePlaylist({ id: "p1" } as Playlist);
  });
  expect(await screen.findByText("Playlist")).toBeTruthy();
  expect(screen.queryByRole("alert")).toBeNull();
});

it("lets the user retry the broken view in place", async () => {
  await act(async () => {
    render(<App />);
  });
  mocks.libraryBroken = false;
  fireEvent.click(screen.getByRole("button", { name: "Try again" }));
  expect(screen.getByText("Library")).toBeTruthy();
});
