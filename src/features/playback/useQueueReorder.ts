import type {
  DragEndEvent,
  DragStartEvent,
  UniqueIdentifier,
} from "@dnd-kit/core";
import { useCallback, useRef } from "react";
import { reorderQueue } from "../../infrastructure/ipc/tauri";
import { runActionWithFeedback } from "../../shared/utils/actionFeedback";
import { useQueueStore } from "./queueStore";

const ENTRY_ID_PREFIX = "queue-entry-";

/**
 * Stable sortable ID for a queue row. Entry IDs identify a single queue
 * occurrence, so duplicate tracks stay distinct; the legacy
 * `${trackId}-${index}` form is only a fallback when no entry ID exists yet.
 */
export function queueSortableId(
  entryId: number | undefined,
  trackId: string,
  index: number,
): string {
  return entryId !== undefined
    ? `${ENTRY_ID_PREFIX}${entryId}`
    : `${trackId}-${index}`;
}

interface CapturedQueueDrag {
  revision: number;
  sourceIndex: number;
  sourceEntryId: number | undefined;
}

type QueueSnapshot = Pick<
  ReturnType<typeof useQueueStore.getState>,
  "tracks" | "entryIds"
>;

function resolveQueueIndex(
  id: UniqueIdentifier,
  state: QueueSnapshot,
): number | null {
  const raw = String(id);
  if (raw.startsWith(ENTRY_ID_PREFIX)) {
    const entryId = Number(raw.slice(ENTRY_ID_PREFIX.length));
    if (!Number.isInteger(entryId)) return null;
    const index = state.entryIds.indexOf(entryId);
    return index >= 0 ? index : null;
  }
  // Legacy rows embedded their index as the final `-` segment.
  const tail = raw.split("-").pop();
  if (tail === undefined || tail === "") return null;
  const index = Number(tail);
  return Number.isInteger(index) && index >= 0 && index < state.tracks.length
    ? index
    : null;
}

/**
 * Shared drag-reorder handlers for the queue screens.
 *
 * The revision, source index and source entry ID are captured from the
 * store at drag-start (never from render closures). If the queue revision
 * changes before the drop — e.g. another window removed an entry — the
 * captured indices no longer describe the same items, so the reorder is
 * cancelled instead of moving whatever now sits at the old index.
 */
export function useQueueReorder(
  failureMessage = "Couldn't reorder the queue.",
) {
  const capturedRef = useRef<CapturedQueueDrag | null>(null);

  const onDragStart = useCallback((event: DragStartEvent) => {
    const state = useQueueStore.getState();
    const sourceIndex = resolveQueueIndex(event.active.id, state);
    if (sourceIndex === null) {
      capturedRef.current = null;
      return;
    }
    capturedRef.current = {
      revision: state.revision,
      sourceIndex,
      sourceEntryId: state.entryIds[sourceIndex],
    };
  }, []);

  const onDragCancel = useCallback(() => {
    capturedRef.current = null;
  }, []);

  const onDragEnd = useCallback(
    (event: DragEndEvent) => {
      const captured = capturedRef.current;
      capturedRef.current = null;
      if (!captured || !event.over || event.active.id === event.over.id) {
        return;
      }
      const state = useQueueStore.getState();
      if (state.revision !== captured.revision) return;
      if (
        captured.sourceEntryId !== undefined &&
        state.entryIds[captured.sourceIndex] !== captured.sourceEntryId
      ) {
        return;
      }
      const targetIndex = resolveQueueIndex(event.over.id, state);
      if (targetIndex === null || targetIndex === captured.sourceIndex) {
        return;
      }
      void runActionWithFeedback(
        () =>
          reorderQueue(captured.sourceIndex, targetIndex, captured.revision),
        { failureMessage },
      );
    },
    [failureMessage],
  );

  return { onDragStart, onDragEnd, onDragCancel };
}
