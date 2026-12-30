// @vitest-environment jsdom

import { act, cleanup, fireEvent, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import VisualizerSeekBar from "./VisualizerSeekBar";

const POINTER = { pointerId: 7, button: 0, isPrimary: true };

describe("VisualizerSeekBar", () => {
  const onSeek = vi.fn();
  const onDragProgress = vi.fn();

  function renderBar(simple = false) {
    return render(
      <VisualizerSeekBar
        track={null}
        progress={0.25}
        durationSecs={100}
        isPlaying={false}
        onSeek={onSeek}
        onDragProgress={onDragProgress}
        simple={simple}
        wrapperClassName="mini-vis-wrap"
      />,
    );
  }

  function dragPreviewCalls() {
    return onDragProgress.mock.calls.filter(([pct]) => pct === null).length;
  }

  beforeEach(() => {
    vi.useFakeTimers();
    onSeek.mockClear();
    onDragProgress.mockClear();
    vi.stubGlobal(
      "ResizeObserver",
      class {
        observe() {}
        unobserve() {}
        disconnect() {}
      },
    );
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
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
  });

  it("a gesture from a previous track cannot seek a new one", () => {
    const { getByRole, rerender } = renderBar();
    const slider = getByRole("slider");
    fireEvent.pointerDown(slider, { ...POINTER, clientX: 50 });
    const seekB = vi.fn();
    rerender(
      <VisualizerSeekBar
        track={null}
        progress={0}
        durationSecs={240}
        isPlaying={false}
        onSeek={seekB}
        onDragProgress={onDragProgress}
        simple={false}
        wrapperClassName="mini-vis-wrap"
      />,
    );
    fireEvent.pointerUp(slider, { ...POINTER, clientX: 80 });
    expect(seekB).not.toHaveBeenCalled();
  });

  it("a generation change with equal duration also cancels the gesture", () => {
    const bar = (generation: number, seek: typeof onSeek) => (
      <VisualizerSeekBar
        track={null}
        progress={0.25}
        durationSecs={100}
        generation={generation}
        isPlaying={false}
        onSeek={seek}
        onDragProgress={onDragProgress}
        simple={false}
        wrapperClassName="mini-vis-wrap"
      />
    );
    const { getByRole, rerender } = render(bar(1, onSeek));
    const slider = getByRole("slider");
    fireEvent.pointerDown(slider, { ...POINTER, clientX: 50 });
    const seekB = vi.fn();
    rerender(bar(2, seekB));
    fireEvent.pointerUp(slider, { ...POINTER, clientX: 80 });
    expect(seekB).not.toHaveBeenCalled();
  });
  it("renders the fallback slider with the playback position aria text", () => {
    const { container, getByRole } = renderBar();
    const slider = getByRole("slider", { name: "Playback position" });
    expect(slider.getAttribute("aria-valuetext")).toBe("0:25 of 1:40");
    expect(container.querySelector(".simple-playback-progress")).toBeTruthy();
    expect(slider.className).toContain("mini-vis-wrap");
  });

  it("renders the simple progress bar without a canvas in simple mode", () => {
    const { container, getByRole } = renderBar(true);
    expect(
      getByRole("slider", { name: "Playback position" }).className,
    ).toContain("mini-vis-wrap");
    expect(container.querySelector("canvas")).toBeNull();
    const span = container.querySelector(
      ".simple-playback-progress > span",
    ) as HTMLElement;
    expect(span).toBeTruthy();
    expect(span.style.transform).toBe("scaleX(0.25)");
  });

  it("forwards the seek fraction on commit and clears the drag preview after 300ms", () => {
    const { getByRole } = renderBar();
    const slider = getByRole("slider", { name: "Playback position" });

    fireEvent.pointerDown(slider, { ...POINTER, clientX: 50 });
    expect(onDragProgress).toHaveBeenLastCalledWith(0.5);

    fireEvent.pointerUp(slider, { ...POINTER, clientX: 50 });
    expect(onSeek).toHaveBeenCalledTimes(1);
    expect(onSeek).toHaveBeenCalledWith(0.5);
    expect(dragPreviewCalls()).toBe(0);

    act(() => {
      vi.advanceTimersByTime(299);
    });
    expect(dragPreviewCalls()).toBe(0);

    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(dragPreviewCalls()).toBe(1);
    expect(onDragProgress).toHaveBeenLastCalledWith(null);
  });

  it("clears the drag preview immediately on cancel and drops the pending commit timer", () => {
    const { getByRole } = renderBar();
    const slider = getByRole("slider", { name: "Playback position" });

    fireEvent.pointerDown(slider, { ...POINTER, clientX: 50 });
    fireEvent.pointerUp(slider, { ...POINTER, clientX: 50 });
    expect(onSeek).toHaveBeenCalledWith(0.5);

    // A new drag supersedes the held preview, then cancelling clears it at once.
    fireEvent.pointerDown(slider, { ...POINTER, clientX: 60 });
    expect(onDragProgress).toHaveBeenLastCalledWith(0.6);
    fireEvent.pointerCancel(slider, { ...POINTER, clientX: 60 });
    expect(dragPreviewCalls()).toBe(1);
    expect(onDragProgress).toHaveBeenLastCalledWith(null);

    act(() => {
      vi.advanceTimersByTime(1000);
    });
    expect(dragPreviewCalls()).toBe(1);
    expect(onSeek).toHaveBeenCalledTimes(1);
  });

  it("clears the pending preview timer on unmount", () => {
    const { getByRole, unmount } = renderBar();
    const slider = getByRole("slider", { name: "Playback position" });

    fireEvent.pointerDown(slider, { ...POINTER, clientX: 50 });
    fireEvent.pointerUp(slider, { ...POINTER, clientX: 50 });
    expect(onSeek).toHaveBeenCalledWith(0.5);
    const callsBeforeUnmount = onDragProgress.mock.calls.length;

    unmount();

    act(() => {
      vi.advanceTimersByTime(1000);
    });
    expect(onDragProgress.mock.calls.length).toBe(callsBeforeUnmount);
    expect(dragPreviewCalls()).toBe(0);
  });
});
