// @vitest-environment jsdom

import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setVolume } from "../../infrastructure/ipc/tauri";
import { notifyActionFailure } from "../../shared/utils/actionFeedback";
import { useVolumeInteraction } from "./useVolumeInteraction";

vi.mock("../../infrastructure/ipc/tauri", () => ({ setVolume: vi.fn() }));
vi.mock("../../shared/utils/actionFeedback", () => ({
  notifyActionFailure: vi.fn(),
}));

describe("useVolumeInteraction", () => {
  const frames = new Map<number, FrameRequestCallback>();
  let nextFrame: number;

  function flushFrame() {
    const callbacks = [...frames.values()];
    frames.clear();
    act(() => {
      for (const callback of callbacks) callback(0);
    });
  }

  function advanceTime(ms: number) {
    act(() => {
      vi.advanceTimersByTime(ms);
    });
  }

  beforeEach(() => {
    vi.useFakeTimers();
    vi.mocked(setVolume).mockReset().mockResolvedValue(undefined);
    vi.mocked(notifyActionFailure).mockClear();
    frames.clear();
    nextFrame = 0;
    vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => {
      const id = nextFrame++;
      frames.set(id, callback);
      return id;
    });
    vi.stubGlobal("cancelAnimationFrame", (id: number) => {
      frames.delete(id);
    });
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it("writes each drag value but paints only the latest value per frame", () => {
    const { result } = renderHook(() => useVolumeInteraction(0.5));

    act(() => {
      result.current.sliderHandlers.onValueChange(0.7);
      result.current.sliderHandlers.onValueChange(0.8);
    });

    expect(setVolume).toHaveBeenNthCalledWith(1, 0.7, undefined);
    expect(setVolume).toHaveBeenNthCalledWith(2, 0.8, undefined);
    expect(frames.size).toBe(1);
    expect(result.current.displayVolume).toBe(0.5);

    flushFrame();
    expect(result.current.displayVolume).toBe(0.8);
    expect(frames.size).toBe(0);
  });

  it.each([true, false])(
    "flushes commit immediately (keep preview: %s)",
    (keepCommitPreview) => {
      const { result, rerender } = renderHook(
        ({ volume }) => useVolumeInteraction(volume, { keepCommitPreview }),
        { initialProps: { volume: 0.5 } },
      );

      act(() => {
        result.current.sliderHandlers.onValueChange(0.8);
        result.current.sliderHandlers.onValueCommit(0.9);
      });

      expect(setVolume).toHaveBeenLastCalledWith(0.9, { immediate: true });
      expect(frames.size).toBe(0);
      expect(result.current.displayVolume).toBe(keepCommitPreview ? 0.9 : 0.5);

      rerender({ volume: 0.6 });
      advanceTime(299);
      expect(result.current.displayVolume).toBe(keepCommitPreview ? 0.9 : 0.6);
      advanceTime(1);
      expect(result.current.displayVolume).toBe(0.6);
    },
  );

  it("restores the starting value on cancel and lets a new drag supersede that preview", () => {
    const { result } = renderHook(() => useVolumeInteraction(0.7));

    act(() => {
      result.current.sliderHandlers.onValueChange(0.9);
      result.current.sliderHandlers.onValueCancel(0.5);
    });

    expect(setVolume).toHaveBeenLastCalledWith(0.5, { immediate: true });
    expect(frames.size).toBe(0);
    expect(result.current.displayVolume).toBe(0.5);

    act(() => result.current.sliderHandlers.onValueChange(0.4));
    flushFrame();
    advanceTime(300);
    expect(result.current.displayVolume).toBe(0.4);

    act(() => result.current.sliderHandlers.onValueCancel(0.5));
    advanceTime(299);
    expect(result.current.displayVolume).toBe(0.5);
    advanceTime(1);
    expect(result.current.displayVolume).toBe(0.7);
  });

  it("drops the frame on unmount but still writes a subsequent slider cleanup cancel", () => {
    const { result, unmount } = renderHook(() => useVolumeInteraction(0.5));
    const { onValueChange, onValueCancel } = result.current.sliderHandlers;

    act(() => onValueChange(0.8));
    expect(frames.size).toBe(1);
    unmount();
    expect(frames.size).toBe(0);

    // Mirrors AccessibleSlider's passive cleanup, after the hook's layout cleanup.
    onValueCancel(0.5);
    expect(setVolume).toHaveBeenLastCalledWith(0.5, { immediate: true });
    expect(vi.getTimerCount()).toBe(0);
  });

  it("clears a held preview timer on unmount", () => {
    const { result, unmount } = renderHook(() =>
      useVolumeInteraction(0.5, { keepCommitPreview: true }),
    );
    act(() => result.current.sliderHandlers.onValueCommit(0.8));
    expect(vi.getTimerCount()).toBe(1);

    unmount();
    expect(vi.getTimerCount()).toBe(0);
  });

  it("shares failure feedback with direct writes and resets it on drag start or cooldown", async () => {
    const error = new Error("volume unavailable");
    vi.mocked(setVolume).mockRejectedValue(error);
    const { result } = renderHook(() => useVolumeInteraction(0.5));

    await act(async () => {
      result.current.persistVolume(0.6, { immediate: true });
      result.current.sliderHandlers.onValueChange(0.7);
    });
    expect(notifyActionFailure).toHaveBeenCalledTimes(1);
    expect(notifyActionFailure).toHaveBeenCalledWith(
      error,
      "Could not change volume.",
    );

    await act(async () => {
      result.current.onInteractionChange(true);
      result.current.sliderHandlers.onValueCommit(0.8);
    });
    expect(notifyActionFailure).toHaveBeenCalledTimes(2);

    advanceTime(1500);
    await act(async () =>
      result.current.persistVolume(0.9, { immediate: true }),
    );
    expect(notifyActionFailure).toHaveBeenCalledTimes(3);
  });
});
