// @vitest-environment jsdom

import type { DragEndEvent, DragStartEvent } from "@dnd-kit/core";
import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { reorderQueue } from "../../infrastructure/ipc/tauri";
import type { Track } from "../../shared/types";
import { useQueueStore } from "./queueStore";
import { queueSortableId, useQueueReorder } from "./useQueueReorder";

vi.mock("../../infrastructure/ipc/tauri", () => ({
  reorderQueue: vi.fn(() => Promise.resolve()),
}));

function track(id: string): Track {
  return { id, title: id, artist: id, duration_secs: 120 } as Track;
}

function startEvent(id: string): DragStartEvent {
  return { active: { id } } as unknown as DragStartEvent;
}

function endEvent(activeId: string, overId: string): DragEndEvent {
  return {
    active: { id: activeId },
    over: { id: overId },
  } as unknown as DragEndEvent;
}

describe("useQueueReorder", () => {
  beforeEach(() => {
    vi.mocked(reorderQueue).mockClear();
    vi.mocked(reorderQueue).mockResolvedValue(undefined);
    useQueueStore.setState({
      tracks: ["A", "B", "C", "D", "E"].map(track),
      entryIds: [1, 2, 3, 4, 5],
      currentIndex: 0,
      revision: 7,
    });
  });

  afterEach(() => {
    cleanup();
  });

  it("reorders with the revision captured at drag-start when it is unchanged", async () => {
    const { result } = renderHook(() => useQueueReorder());
    const sourceId = queueSortableId(3, "C", 2);
    const targetId = queueSortableId(5, "E", 4);

    act(() => result.current.onDragStart(startEvent(sourceId)));
    await act(async () =>
      result.current.onDragEnd(endEvent(sourceId, targetId)),
    );

    expect(reorderQueue).toHaveBeenCalledTimes(1);
    expect(reorderQueue).toHaveBeenCalledWith(2, 4, 7);
  });

  it("cancels the reorder when the queue revision changes mid-drag", async () => {
    const { result } = renderHook(() => useQueueReorder());
    const sourceId = queueSortableId(3, "C", 2);
    const targetId = queueSortableId(5, "E", 4);

    act(() => result.current.onDragStart(startEvent(sourceId)));
    // Another window deletes B: C and E shift, and the revision advances.
    act(() => {
      useQueueStore.setState({
        tracks: ["A", "C", "D", "E"].map(track),
        entryIds: [1, 3, 4, 5],
        revision: 8,
      });
    });
    await act(async () =>
      result.current.onDragEnd(endEvent(sourceId, targetId)),
    );

    // Must not move D (now at the captured index 2) under revision 8.
    expect(reorderQueue).not.toHaveBeenCalledWith(2, 3, 8);
    expect(reorderQueue).not.toHaveBeenCalled();
  });

  it("distinguishes duplicate tracks by entry ID, not track ID", async () => {
    useQueueStore.setState({
      tracks: [track("A"), track("dup"), track("dup"), track("dup")],
      entryIds: [10, 11, 12, 13],
      currentIndex: 0,
      revision: 3,
    });
    const { result } = renderHook(() => useQueueReorder());

    const secondDup = queueSortableId(12, "dup", 2);
    const firstDup = queueSortableId(11, "dup", 1);
    act(() => result.current.onDragStart(startEvent(secondDup)));
    await act(async () =>
      result.current.onDragEnd(endEvent(secondDup, firstDup)),
    );
    expect(reorderQueue).toHaveBeenLastCalledWith(2, 1, 3);

    const lastDup = queueSortableId(13, "dup", 3);
    act(() => result.current.onDragStart(startEvent(firstDup)));
    await act(async () =>
      result.current.onDragEnd(endEvent(firstDup, lastDup)),
    );
    expect(reorderQueue).toHaveBeenLastCalledWith(1, 3, 3);
    expect(reorderQueue).toHaveBeenCalledTimes(2);
  });

  it("falls back to legacy index IDs when no entry IDs are present", async () => {
    useQueueStore.setState({ entryIds: [], revision: 5 });
    const { result } = renderHook(() => useQueueReorder());

    act(() => result.current.onDragStart(startEvent("C-2")));
    await act(async () => result.current.onDragEnd(endEvent("C-2", "E-4")));

    expect(reorderQueue).toHaveBeenCalledWith(2, 4, 5);
  });

  it("does nothing on drop without a captured drag or after cancel", async () => {
    const { result } = renderHook(() => useQueueReorder());
    const sourceId = queueSortableId(3, "C", 2);
    const targetId = queueSortableId(5, "E", 4);

    await act(async () =>
      result.current.onDragEnd(endEvent(sourceId, targetId)),
    );
    expect(reorderQueue).not.toHaveBeenCalled();

    act(() => result.current.onDragStart(startEvent(sourceId)));
    act(() => result.current.onDragCancel());
    await act(async () =>
      result.current.onDragEnd(endEvent(sourceId, targetId)),
    );
    expect(reorderQueue).not.toHaveBeenCalled();
  });
});
