// @vitest-environment jsdom

import type { DndContextProps } from "@dnd-kit/core";
import { act, cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Track } from "../../shared/types";
import { usePlayerStore } from "./playerStore";
import QueuePanel from "./QueuePanel";
import { useQueueStore } from "./queueStore";
import { queueSortableId } from "./useQueueReorder";

const probe = vi.hoisted(() => ({
  start: undefined as DndContextProps["onDragStart"],
  end: undefined as DndContextProps["onDragEnd"],
  cancel: undefined as DndContextProps["onDragCancel"],
  reorder: vi.fn(() => Promise.resolve()),
}));

vi.mock("../../shared/hooks/useArtwork", () => ({ useArtwork: () => ({}) }));
vi.mock("../../shared/components/CustomScrollbar", () => ({
  default: () => null,
}));
vi.mock("../../infrastructure/ipc/tauri", () => {
  const resolved = () => Promise.resolve();
  return {
    reorderQueue: probe.reorder,
    clearHistory: vi.fn(resolved),
    clearQueue: vi.fn(resolved),
    clearUpNext: vi.fn(resolved),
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

it("shows a paused track but not a stopped queue cursor as Now Playing", () => {
  setQueue(["A", "B"], [1, 2], 1);
  usePlayerStore.setState({ currentTrack: track("A"), isPlaying: false });
  const view = render(<QueuePanel />);
  expect(view.queryByText("Now Playing")).toBeTruthy();
  act(() => usePlayerStore.setState({ currentTrack: null }));
  expect(view.queryByText("Now Playing")).toBeNull();
  view.unmount();
});

describe("QueuePanel drag reorder", () => {
  beforeEach(() => {
    probe.reorder.mockClear();
    probe.start = undefined;
    probe.end = undefined;
    probe.cancel = undefined;
    setQueue(["A", "B", "C", "D", "E"], [1, 2, 3, 4, 5], 7);
  });

  afterEach(() => {
    cleanup();
  });

  it("does not reorder when the queue revision changes mid-drag", async () => {
    render(<QueuePanel />);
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

    // Index 2 is now D, so (2, 3, 8) would move the wrong item.
    expect(probe.reorder).not.toHaveBeenCalledWith(2, 3, 8);
    expect(probe.reorder).not.toHaveBeenCalled();
  });

  it("reorders at the captured revision when the queue is unchanged", async () => {
    render(<QueuePanel />);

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
