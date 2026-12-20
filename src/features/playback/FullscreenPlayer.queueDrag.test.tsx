// @vitest-environment jsdom

import type { DndContextProps } from "@dnd-kit/core";
import { act, cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Track } from "../../shared/types";
import FullscreenPlayer from "./FullscreenPlayer";
import { useQueueStore } from "./queueStore";
import { queueSortableId } from "./useQueueReorder";

const probe = vi.hoisted(() => ({
  start: undefined as DndContextProps["onDragStart"],
  end: undefined as DndContextProps["onDragEnd"],
  cancel: undefined as DndContextProps["onDragCancel"],
  reorder: vi.fn(() => Promise.resolve()),
}));

vi.mock("../../shared/hooks/useArtwork", () => ({
  useArtwork: () => ({ artworkUrl: null }),
}));
vi.mock("../../infrastructure/ipc/tauri", () => {
  const resolved = () => Promise.resolve();
  return {
    reorderQueue: probe.reorder,
    setVolume: vi.fn(resolved),
    seekTo: vi.fn(resolved),
    clearHistory: vi.fn(resolved),
    clearUpNext: vi.fn(resolved),
    leaveTheaterMode: vi.fn(resolved),
    playQueueIndex: vi.fn(resolved),
    removeQueueEntry: vi.fn(resolved),
  };
});
vi.mock("@dnd-kit/core", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@dnd-kit/core")>()),
  DndContext: (props: DndContextProps) => {
    probe.start = props.onDragStart;
    probe.end = props.onDragEnd;
    probe.cancel = props.onDragCancel;
    return null;
  },
}));

function track(id: string): Track {
  return { id, title: id, artist: id, duration_secs: 120 } as Track;
}

function setQueue(ids: string[], entryIds: number[], revision: number) {
  useQueueStore.setState({
    currentIndex: 0,
    tracks: ids.map(track),
    entryIds,
    revision,
  });
}

describe("FullscreenPlayer drag reorder", () => {
  beforeEach(() => {
    probe.reorder.mockClear();
    probe.start = undefined;
    probe.end = undefined;
    probe.cancel = undefined;
    setQueue(["A", "B", "C", "D", "E"], [1, 2, 3, 4, 5], 7);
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
    vi.stubGlobal(
      "ResizeObserver",
      class {
        observe() {}
        unobserve() {}
        disconnect() {}
      },
    );
    // jsdom has no 2D canvas; the visualizer only needs a context that
    // accepts draw calls.
    const canvasContext: unknown = new Proxy(() => {}, {
      get: () => canvasContext,
      apply: () => canvasContext,
      set: () => true,
    });
    vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockImplementation(
      () => canvasContext as CanvasRenderingContext2D,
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
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
  });

  it("does not reorder when the queue revision changes mid-drag", async () => {
    render(<FullscreenPlayer onExit={() => {}} />);
    expect(probe.start).toBeTypeOf("function");
    expect(probe.end).toBeTypeOf("function");

    const sourceId = queueSortableId(3, "C", 2);
    const targetId = queueSortableId(5, "E", 4);
    act(() => probe.start?.({ active: { id: sourceId } } as never));

    // Another window deletes B (revision 7 -> 8) while C is being dragged.
    act(() => setQueue(["A", "C", "D", "E"], [1, 3, 4, 5], 8));

    await act(async () => {
      probe.end?.({
        active: { id: sourceId },
        over: { id: targetId },
      } as never);
    });

    expect(probe.reorder).not.toHaveBeenCalledWith(2, 3, 8);
    expect(probe.reorder).not.toHaveBeenCalled();
  });

  it("reorders at the captured revision when the queue is unchanged", async () => {
    render(<FullscreenPlayer onExit={() => {}} />);

    const sourceId = queueSortableId(3, "C", 2);
    const targetId = queueSortableId(5, "E", 4);
    act(() => probe.start?.({ active: { id: sourceId } } as never));
    await act(async () => {
      probe.end?.({
        active: { id: sourceId },
        over: { id: targetId },
      } as never);
    });

    expect(probe.reorder).toHaveBeenCalledTimes(1);
    expect(probe.reorder).toHaveBeenCalledWith(2, 4, 7);
  });
});
