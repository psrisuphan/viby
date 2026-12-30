// @vitest-environment jsdom
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import type { Waveform } from "../../generated/bindings";
import type { Track } from "../../shared/types";
import { useLibraryStore } from "../library/libraryStore";
import { forgetWaveforms, levelsAt } from "./useWaveform";
import VisualizerSeekBar from "./VisualizerSeekBar";
import { peakPath, SongWaveform } from "./Waveform";

const { request } = vi.hoisted(() => ({ request: vi.fn() }));
vi.mock("../../infrastructure/ipc/tauri", () => ({ getWaveform: request }));
function deferred() {
  let resolve!: (wave: Waveform) => void;
  const promise = new Promise<Waveform>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}
const track = { id: "a" } as Track;
const data: Waveform = {
  peaks: [0, 64, 255],
  window_ms: 50,
  levels: [255, 0, 0, 0, 255, 0, 0, 0, 255],
};
const slider = (song: Track, progress: number, simple = false) => (
  <VisualizerSeekBar
    track={song}
    progress={progress}
    durationSecs={100}
    isPlaying
    onDragProgress={vi.fn()}
    onSeek={vi.fn()}
    wrapperClassName="mini-vis-wrap"
    simple={simple}
  />
);
afterEach(() => {
  cleanup();
  forgetWaveforms();
  request.mockReset();
  vi.useRealTimers();
});
it("uses the playback clock for the three bands across forward and backward seeks", () => {
  expect(levelsAt(data, 0.102)?.high).toBe(1);
  expect(levelsAt(data, 0.049)?.low).toBe(1);
  expect(levelsAt(data, 0.05)?.mid).toBe(1);
  expect(levelsAt(data, 0.15)).toBeNull();
  expect(peakPath(data.peaks, 1)).toBe("M0.5 4V96");
});
it("keeps the shape and updates fractional progress while unfocused", async () => {
  request.mockResolvedValue(data);
  const { container, rerender } = render(slider(track, 0.25));
  await waitFor(() =>
    expect(container.querySelector(".waveform")).toBeTruthy(),
  );
  const path = container.querySelector("path");
  const shape = path?.getAttribute("d");
  fireEvent.blur(window);
  rerender(slider(track, 0.375));
  expect(container.querySelector("path")).toBe(path);
  expect(path?.getAttribute("d")).toBe(shape);
  expect(
    container.querySelector<HTMLElement>(".waveform-head")?.style.left,
  ).toBe("37.5%");
  expect(
    container.querySelector<HTMLElement>(".waveform-played")?.style.clipPath,
  ).toContain("62.5%");
  expect(request).toHaveBeenCalledTimes(1);
  rerender(slider(track, 0.375, true));
  expect(container.querySelector(".simple-playback-progress")).toBeTruthy();
  expect(screen.getByRole("slider")).toBeTruthy();
});
it("leaves the plain bar on failure and ignores outdated completions", async () => {
  const pending = deferred();
  request
    .mockReturnValueOnce(pending.promise)
    .mockRejectedValueOnce(new Error("missing"));
  const { container, rerender } = render(slider(track, 0));
  expect(container.querySelector(".simple-playback-progress")).toBeTruthy();
  await waitFor(() => expect(request).toHaveBeenCalledTimes(1));
  rerender(slider({ id: "b" } as Track, 0));
  await waitFor(() => expect(request).toHaveBeenCalledTimes(2));
  await act(async () => pending.resolve(data));
  expect(container.querySelector(".waveform")).toBeNull();
});
it("skips scrolling rows and drops queued thumbnails after unmount", async () => {
  vi.useFakeTimers();
  const pending = deferred();
  request.mockReturnValueOnce(pending.promise);
  const { rerender, unmount } = render(<SongWaveform track={track} paused />);
  await act(() => vi.advanceTimersByTimeAsync(500));
  expect(request).not.toHaveBeenCalled();
  rerender(
    <>
      <SongWaveform track={track} paused={false} />
      <SongWaveform track={{ id: "b" } as Track} paused={false} />
    </>,
  );
  await act(() => vi.advanceTimersByTimeAsync(500));
  expect(request).toHaveBeenCalledTimes(1);
  unmount();
  await act(async () => pending.resolve(data));
  expect(request).toHaveBeenCalledTimes(1);
});

it("refreshes the playing waveform after rescanning the same track", async () => {
  request
    .mockResolvedValueOnce(data)
    .mockResolvedValueOnce({ ...data, peaks: [0, 0, 0] });
  const { container } = render(slider(track, 0.25));
  await waitFor(() => expect(container.querySelector("path")).toBeTruthy());
  const before = container.querySelector("path")?.getAttribute("d");
  act(() => useLibraryStore.getState().setTracks([track]));
  await waitFor(() =>
    expect(container.querySelector("path")?.getAttribute("d")).not.toBe(before),
  );
  expect(request).toHaveBeenCalledTimes(2);
});
it("does not schedule analysis with reduced effects", async () => {
  vi.useFakeTimers();
  const { container } = render(slider(track, 0.25, true));
  await act(() => vi.advanceTimersByTimeAsync(300));
  expect(container.querySelector(".simple-playback-progress")).toBeTruthy();
  expect(request).not.toHaveBeenCalled();
});
