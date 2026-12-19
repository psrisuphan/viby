// @vitest-environment jsdom
import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  useModeTransition,
  WINDOW_MODE_TRANSITION_MS,
} from "./useModeTransition";

describe("useModeTransition", () => {
  afterEach(() => {
    cleanup();
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it("runs the mode action after the transition delay and resets state", async () => {
    vi.useFakeTimers();
    const action = vi.fn(() => Promise.resolve());
    const { result } = renderHook(() =>
      useModeTransition(action, "Couldn't switch mode."),
    );

    expect(result.current[0]).toBe(false);

    act(() => result.current[1]());
    expect(result.current[0]).toBe(true);
    expect(action).not.toHaveBeenCalled();

    await act(async () => {
      vi.advanceTimersByTime(WINDOW_MODE_TRANSITION_MS);
      await Promise.resolve();
    });

    expect(action).toHaveBeenCalledTimes(1);
    expect(result.current[0]).toBe(false);
  });

  it("clears a pending transition timer on unmount", () => {
    vi.useFakeTimers();
    const action = vi.fn(() => Promise.resolve());
    const { result, unmount } = renderHook(() =>
      useModeTransition(action, "Couldn't switch mode."),
    );

    act(() => result.current[1]());
    unmount();

    act(() => {
      vi.advanceTimersByTime(WINDOW_MODE_TRANSITION_MS);
    });

    expect(action).not.toHaveBeenCalled();
  });

  it("replaces an earlier pending transition when triggered again", async () => {
    vi.useFakeTimers();
    const action = vi.fn(() => Promise.resolve());
    const { result } = renderHook(() =>
      useModeTransition(action, "Couldn't switch mode."),
    );

    act(() => result.current[1]());
    act(() => {
      vi.advanceTimersByTime(100);
    });
    act(() => result.current[1]());
    act(() => {
      vi.advanceTimersByTime(100);
    });
    expect(action).not.toHaveBeenCalled();

    await act(async () => {
      vi.advanceTimersByTime(WINDOW_MODE_TRANSITION_MS - 100);
      await Promise.resolve();
    });

    expect(action).toHaveBeenCalledTimes(1);
  });
});
