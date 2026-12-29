// @vitest-environment jsdom

import { cleanup, fireEvent, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setVolume, toggleMutePlayback } from "../../infrastructure/ipc/tauri";
import type { Track } from "../../shared/types";
import PlayerBar from "./PlayerBar";
import { usePlayerStore } from "./playerStore";
import { expectVolumeCommit } from "./volumeCommitAssertions";

vi.mock("../../infrastructure/ipc/tauri", () => ({
  getTrackEqOverride: () => Promise.resolve(null),
  toggleMutePlayback: vi.fn(() => Promise.resolve()),
  setVolume: vi.fn(() => Promise.resolve()),
}));

vi.mock("../../shared/hooks/useArtwork", () => ({
  useArtwork: () => ({ artworkUrl: null }),
}));

describe("PlayerBar volume controls", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    vi.mocked(setVolume).mockClear();
    usePlayerStore.setState({
      currentTrack: { id: "1", title: "One" } as Track,
      volume: 0.5,
      isMuted: false,
    });
    window.matchMedia = vi.fn().mockImplementation((query: string) => ({
      matches: false,
      media: query,
      onchange: null,
      addEventListener: () => {},
      removeEventListener: () => {},
      addListener: () => {},
      removeListener: () => {},
      dispatchEvent: () => false,
    }));
    Element.prototype.setPointerCapture = () => {};
    Element.prototype.hasPointerCapture = () => true;
    Element.prototype.releasePointerCapture = () => {};
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue({
      left: 0,
      top: 0,
      right: 100,
      bottom: 10,
      width: 100,
      height: 10,
      x: 0,
      y: 0,
      toJSON: () => ({}),
    } as DOMRect);
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it("keeps mute a single click and supports keyboard volume changes", () => {
    const { getByRole } = render(<PlayerBar />);
    fireEvent.click(getByRole("button", { name: "Mute" }));
    expect(toggleMutePlayback).toHaveBeenCalledTimes(1);
    const slider = getByRole("slider", { name: "Volume" });
    fireEvent.keyDown(slider, { key: "ArrowRight" });
    expect(setVolume).toHaveBeenLastCalledWith(0.51, { immediate: true });
  });

  it("commits the release value and holds the preview for 300 ms", () => {
    const { getByRole } = render(<PlayerBar />);
    expectVolumeCommit(getByRole("slider", { name: "Volume" }), true);
  });

  it("reverts once to the starting volume and schedules no preview reset after unmount", () => {
    const setTimeoutSpy = vi.spyOn(window, "setTimeout");
    const previewResetsScheduled = () =>
      setTimeoutSpy.mock.calls.filter(([, delay]) => delay === 300).length;
    const { getByRole, unmount } = render(<PlayerBar />);

    fireEvent.pointerDown(getByRole("slider", { name: "Volume" }), {
      pointerId: 7,
      button: 0,
      isPrimary: true,
      clientX: 80,
    });
    expect(setVolume).toHaveBeenCalledTimes(1);
    expect(setVolume).toHaveBeenLastCalledWith(0.8, undefined);
    expect(previewResetsScheduled()).toBe(0);

    unmount();

    expect(setVolume).toHaveBeenCalledTimes(2);
    expect(setVolume).toHaveBeenLastCalledWith(0.5, { immediate: true });
    expect(previewResetsScheduled()).toBe(0);

    vi.advanceTimersByTime(400);
    expect(setVolume).toHaveBeenCalledTimes(2);
  });
});
