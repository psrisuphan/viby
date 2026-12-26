// @vitest-environment jsdom
import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Track } from "../../shared/types";
import { useSettingsStore } from "../settings/settingsStore";
import PlayerBar from "./PlayerBar";
import { usePlaybackProgressStore } from "./playbackProgressStore";
import { usePlayerStore } from "./playerStore";

vi.mock("../../infrastructure/ipc/tauri", () => ({
  getTrackEqOverride: () => Promise.resolve(null),
}));
vi.mock("../../shared/hooks/useArtwork", () => ({
  useArtwork: () => ({ artworkUrl: null }),
}));

const { setProgress } = usePlaybackProgressStore.getState();

beforeEach(() => {
  usePlaybackProgressStore.setState(usePlaybackProgressStore.getInitialState());
  usePlayerStore.setState({
    currentTrack: {
      id: "1",
      title: "Song",
      artist: "Artist",
      duration_secs: 240,
    } as Track,
    isPlaying: true,
  });
  setProgress(60, 240, 1, 1);
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  useSettingsStore.setState(useSettingsStore.getInitialState());
});

async function renderProgress(reducedMotion = false) {
  vi.stubGlobal("matchMedia", () => ({
    matches: reducedMotion,
    addEventListener: vi.fn(),
    removeEventListener: vi.fn(),
  }));
  await act(async () => {
    render(<PlayerBar />);
  });
  return screen.getByRole("slider", { name: "Playback position" });
}

function parts(slider: HTMLElement) {
  const fill = slider.querySelector<HTMLElement>(".progress-bar-fill");
  const thumb = slider.querySelector<HTMLElement>(".progress-bar-thumb");
  if (!fill || !thumb) throw new Error("Missing progress bar parts");
  return { fill, thumb };
}

it("keeps the fill and thumb for ordinary playback and aims one tick ahead", async () => {
  const slider = await renderProgress();
  const { fill, thumb } = parts(slider);
  act(() => setProgress(60.1, 240, 1, 2));
  expect(parts(slider).fill).toBe(fill);
  expect(parts(slider).thumb).toBe(thumb);
  expect(fill.classList.contains("is-smoothing")).toBe(true);
  expect(thumb.classList.contains("is-smoothing")).toBe(true);
  expect(Number.parseFloat(thumb.style.left)).toBeCloseTo((60.2 / 240) * 100);
});

it.each([
  ["a new song", 0, 2],
  ["a five-second skip", 65, 2],
  ["returning to the window", 180, 1],
  ["a restart", 0, 1],
] as const)(
  "replaces both visuals but keeps slider focus on %s",
  async (_, position, generation) => {
    const slider = await renderProgress();
    slider.focus();
    const before = parts(slider);
    act(() => {
      setProgress(position, 240, generation, 2);
      // A second update in the same render must not mask the jump.
      setProgress(position + 0.1, 240, generation, 3);
    });
    const after = parts(slider);
    expect(after.fill).not.toBe(before.fill);
    expect(after.thumb).not.toBe(before.thumb);
    expect(document.activeElement).toBe(slider);
    expect(Number.parseFloat(after.thumb.style.left)).toBeCloseTo(
      ((position + 0.2) / 240) * 100,
    );
  },
);

it("jumps on return when updates continued while the page was hidden", async () => {
  const slider = await renderProgress();
  slider.focus();
  const before = parts(slider);
  const visibility = vi.spyOn(document, "visibilityState", "get");
  try {
    visibility.mockReturnValue("hidden");
    act(() => {
      document.dispatchEvent(new Event("visibilitychange"));
      for (let tick = 1; tick <= 20; tick++)
        setProgress(60 + tick / 10, 240, 1, 1 + tick);
    });
    expect(parts(slider).fill).toBe(before.fill);

    visibility.mockReturnValue("visible");
    act(() => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
  } finally {
    visibility.mockRestore();
  }
  const after = parts(slider);
  expect(after.fill).not.toBe(before.fill);
  expect(after.thumb).not.toBe(before.thumb);
  expect(document.activeElement).toBe(slider);
  expect(Number.parseFloat(after.thumb.style.left)).toBeCloseTo(
    (62.1 / 240) * 100,
  );
});

it.each(["paused", "reduced motion", "reduced effects"])(
  "does not smooth or look ahead with %s",
  async (mode) => {
    usePlayerStore.setState({ isPlaying: mode !== "paused" });
    useSettingsStore.setState({
      reduceVisualEffects: mode === "reduced effects",
    });
    const slider = await renderProgress(mode === "reduced motion");
    act(() => setProgress(120, 240, 2, 1));
    const { fill, thumb } = parts(slider);
    expect(fill.classList.contains("is-smoothing")).toBe(false);
    expect(thumb.classList.contains("is-smoothing")).toBe(false);
    expect(fill.style.transform).toBe("scaleX(0.5)");
    expect(thumb.style.left).toBe("50%");
  },
);
