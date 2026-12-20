import { useVirtualizer } from "@tanstack/react-virtual";
import {
  ChevronDown,
  ChevronRight,
  GripVertical,
  Music,
  Play,
  Trash2,
  X,
} from "lucide-react";
import { useLayoutEffect, useRef, useState } from "react";
import { useUiStore } from "../../app/state/uiStore";
import {
  clearHistory,
  clearQueue,
  clearUpNext,
  playQueueIndex,
  removeQueueEntry,
  reorderQueue,
} from "../../infrastructure/ipc/tauri";
import ConfirmDialog from "../../shared/components/ConfirmDialog";
import CustomScrollbar from "../../shared/components/CustomScrollbar";
import { useArtwork } from "../../shared/hooks/useArtwork";
import type { Track } from "../../shared/types";
import { runActionWithFeedback } from "../../shared/utils/actionFeedback";
import { usePlayerStore } from "./playerStore";
import { useQueueStore } from "./queueStore";
import "./QueuePanel.css";

import {
  closestCenter,
  DndContext,
  type DragEndEvent,
  type DraggableAttributes,
  type DraggableSyntheticListeners,
  KeyboardSensor,
  MouseSensor,
  TouchSensor,
  useSensor,
  useSensors,
} from "@dnd-kit/core";
import {
  SortableContext,
  sortableKeyboardCoordinates,
  useSortable,
  verticalListSortingStrategy,
} from "@dnd-kit/sortable";

function EqVisualizer({ isPlaying }: { isPlaying: boolean }) {
  return (
    <div
      className={`eq-visualizer${isPlaying ? " eq-playing" : ""}`}
      aria-hidden
    >
      <span className="eq-bar" />
      <span className="eq-bar" />
      <span className="eq-bar" />
      <span className="eq-bar" />
    </div>
  );
}

// DraggableSyntheticListeners is Record<string, Function>, whose index
// signature cannot be intersected with DraggableAttributes' named string
// props (role, tabIndex, ...). Keep them as separate fields and spread
// them, in the same order as before, onto the handle element.
type DragHandleProps = {
  attributes: DraggableAttributes;
  listeners: DraggableSyntheticListeners;
  ref: (element: HTMLElement | null) => void;
};

interface QueueItemRowProps {
  track: Track;
  isDragged?: boolean;
  isActive?: boolean;
  isPlaying?: boolean;
  onPlayClick: (e: React.MouseEvent) => void;
  onDoubleClick: () => void;
  onRemove?: (e: React.MouseEvent) => void;
  showDragHandle?: boolean;
  dragHandleProps?: DragHandleProps;
  loadArtworkPaused?: boolean;
}

function QueueItemRow({
  track,
  isDragged,
  isActive,
  isPlaying,
  onPlayClick,
  onDoubleClick,
  onRemove,
  showDragHandle,
  dragHandleProps,
  loadArtworkPaused,
}: QueueItemRowProps) {
  const { artworkUrl } = useArtwork(track.id, {
    paused: loadArtworkPaused,
    size: 128,
  });

  return (
    <div
      className={`queue-item ${isDragged ? "is-dragged" : ""} ${isActive ? "active" : ""}`}
      onDoubleClick={onDoubleClick}
    >
      <div className="queue-item-art">
        {artworkUrl ? (
          <img src={artworkUrl} alt="" className="queue-item-art-img" />
        ) : (
          <Music size={14} className="text-tertiary" />
        )}
        <button
          type="button"
          className="queue-item-play-btn"
          onClick={onPlayClick}
          aria-label={`Play ${track.title}`}
        >
          <Play size={12} fill="currentColor" style={{ marginLeft: "1px" }} />
        </button>
      </div>

      <div className="queue-item-info">
        <div className="queue-item-title truncate">{track.title}</div>
        <div className="queue-item-artist truncate">{track.artist}</div>
      </div>

      {isActive && isPlaying !== undefined && (
        <EqVisualizer isPlaying={isPlaying} />
      )}

      {showDragHandle && onRemove && (
        <div className="queue-item-actions">
          <div
            className="drag-handle"
            title="Drag to reorder"
            style={{ cursor: "grab" }}
            ref={dragHandleProps?.ref}
            {...dragHandleProps?.attributes}
            {...dragHandleProps?.listeners}
          >
            <GripVertical size={16} />
          </div>
          <button
            type="button"
            className="icon-btn--sm queue-item-remove"
            onClick={onRemove}
            title="Remove from queue"
            aria-label={`Remove ${track.title} from queue`}
          >
            <X size={14} />
          </button>
        </div>
      )}
    </div>
  );
}

// Virtual + sortable item.
// Uses `top` for virtual positioning so WebKitGTK reports correct getBoundingClientRect()
// values — stacked CSS transforms confuse WebKit's rect calculation which breaks collision
// detection. The dnd-kit translate is applied on top of `top`, giving correct cursor tracking.
function VirtualSortableQueueItemRow(
  props: QueueItemRowProps & {
    id: string;
    virtualStart: number;
    virtualSize: number;
    scrollMargin: number;
  },
) {
  const {
    attributes,
    listeners,
    setNodeRef,
    setActivatorNodeRef,
    transform,
    transition,
    isDragging,
  } = useSortable({ id: props.id });

  const style: React.CSSProperties = {
    position: "absolute",
    top: `${props.virtualStart - props.scrollMargin}px`,
    left: 0,
    width: "100%",
    height: `${props.virtualSize}px`,
    transform: transform ? `translateY(${transform.y}px)` : undefined,
    transition,
    zIndex: isDragging ? 10 : 0,
    opacity: isDragging ? 0.85 : 1,
  };

  return (
    <div ref={setNodeRef} style={style}>
      <QueueItemRow
        {...props}
        dragHandleProps={{
          ref: setActivatorNodeRef,
          attributes,
          listeners,
        }}
      />
    </div>
  );
}

export default function QueuePanel({ compact = false }: { compact?: boolean }) {
  const activeSection = useUiStore((state) => state.activeSection);
  const setQueueOpen = useUiStore((s) => s.setQueueOpen);
  const isHomeOverlay = !compact && activeSection === "home";
  const tracks = useQueueStore((s) => s.tracks);
  const entryIds = useQueueStore((s) => s.entryIds);
  const queueRevision = useQueueStore((s) => s.revision);
  const currentIndex = useQueueStore((s) => s.currentIndex);
  const isPlaying = usePlayerStore((s) => s.isPlaying);

  const [showHistory, setShowHistory] = useState(false);
  const [confirmQueueClear, setConfirmQueueClear] = useState(false);
  const [confirmHistoryClear, setConfirmHistoryClear] = useState(false);

  const queueContentRef = useRef<HTMLDivElement>(null);
  const previousListRef = useRef<HTMLDivElement>(null);
  const upNextListRef = useRef<HTMLDivElement>(null);
  const [previousScrollMargin, setPreviousScrollMargin] = useState(0);
  const [scrollMargin, setScrollMargin] = useState(0);

  const sensors = useSensors(
    useSensor(MouseSensor, { activationConstraint: { distance: 5 } }),
    useSensor(TouchSensor),
    useSensor(KeyboardSensor, {
      coordinateGetter: sortableKeyboardCoordinates,
    }),
  );

  const currentTrack =
    currentIndex !== null && currentIndex >= 0 && currentIndex < tracks.length
      ? tracks[currentIndex]
      : null;

  const previousCount =
    currentIndex !== null && currentIndex >= 0 ? currentIndex : tracks.length;
  const upNextStart =
    currentIndex !== null && currentIndex >= 0
      ? currentIndex + 1
      : tracks.length;
  const upNextCount = Math.max(0, tracks.length - upNextStart);

  useLayoutEffect(() => {
    if (!showHistory) {
      setPreviousScrollMargin(0);
      return;
    }
    if (!queueContentRef.current || !previousListRef.current) return;
    const listTop = previousListRef.current.getBoundingClientRect().top;
    const containerTop = queueContentRef.current.getBoundingClientRect().top;
    setPreviousScrollMargin(
      listTop - containerTop + queueContentRef.current.scrollTop,
    );
  }, [showHistory, previousCount]);

  // Recompute scrollMargin whenever sections above the Up Next list change height
  useLayoutEffect(() => {
    if (!queueContentRef.current || !upNextListRef.current) return;
    const listTop = upNextListRef.current.getBoundingClientRect().top;
    const containerTop = queueContentRef.current.getBoundingClientRect().top;
    setScrollMargin(listTop - containerTop + queueContentRef.current.scrollTop);
  }, [showHistory, currentIndex, upNextCount]);

  const upNextVirtualizer = useVirtualizer({
    count: upNextCount,
    getScrollElement: () => queueContentRef.current,
    estimateSize: () => 52, // 50px item height + 2px gap
    overscan: 4,
    scrollMargin,
  });

  const previousVirtualizer = useVirtualizer({
    count: showHistory ? previousCount : 0,
    getScrollElement: () => queueContentRef.current,
    estimateSize: () => 52, // 50px item height + 2px gap
    overscan: 4,
    scrollMargin: previousScrollMargin,
  });

  const upNextVirtualItems = upNextVirtualizer.getVirtualItems();
  const previousVirtualItems = previousVirtualizer.getVirtualItems();
  const sortableItems = upNextVirtualItems
    .map((virtualRow) => {
      const actualIdx = upNextStart + virtualRow.index;
      const track = tracks[actualIdx];
      return track ? `${track.id}-${actualIdx}` : null;
    })
    .filter((id): id is string => id !== null);

  const handleClearAll = () => setConfirmQueueClear(true);
  const confirmClearAll = () => {
    setConfirmQueueClear(false);
    void runActionWithFeedback(() => clearQueue(), {
      failureMessage: "Couldn't clear the queue.",
    });
  };
  const handleClearHistory = () => setConfirmHistoryClear(true);
  const confirmClearHistory = () => {
    setConfirmHistoryClear(false);
    void runActionWithFeedback(() => clearHistory(), {
      failureMessage: "Couldn't clear play history.",
    });
  };
  const handleClearUpNext = () =>
    runActionWithFeedback(() => clearUpNext(), {
      failureMessage: "Couldn't clear upcoming tracks.",
    });

  const handleRemove = (e: React.MouseEvent, entryId: number | undefined) => {
    e.stopPropagation();
    // Remove by entry identity, never by rendered index: another window may
    // have removed an earlier entry, shifting indices before this click
    // reaches the backend. Without an entry ID there is nothing safe to do.
    return runActionWithFeedback(
      () =>
        entryId === undefined
          ? Promise.reject(
              new Error("This queued track is no longer available."),
            )
          : removeQueueEntry(entryId),
      {
        failureMessage: "Couldn't remove this track from the queue.",
      },
    );
  };

  const handlePlay = (index: number) =>
    runActionWithFeedback(() => playQueueIndex(index), {
      failureMessage: "Couldn't play this queued track.",
    });

  const handleDragEnd = (event: DragEndEvent) => {
    const { active, over } = event;
    if (over && active.id !== over.id) {
      const oldIdxStr = (active.id as string).split("-").pop();
      const newIdxStr = (over.id as string).split("-").pop();
      if (oldIdxStr && newIdxStr) {
        void runActionWithFeedback(
          () =>
            reorderQueue(
              parseInt(oldIdxStr, 10),
              parseInt(newIdxStr, 10),
              queueRevision,
            ),
          { failureMessage: "Couldn't reorder the queue." },
        );
      }
    }
  };

  return (
    <aside
      className={`queue-panel${compact ? " is-compact" : ` animate-slide-right${isHomeOverlay ? " is-home-overlay" : ""}`}`}
    >
      <div className="queue-header">
        <div className="queue-title-group">
          <h2>Play Queue</h2>
        </div>
        <div className="queue-actions">
          <button
            type="button"
            className="icon-btn--sm queue-clear-btn"
            onClick={handleClearAll}
            title="Clear queue (keeps current track)"
          >
            <span className="text-xs">Clear All</span>
          </button>
          <button
            type="button"
            className="icon-btn"
            onClick={() => setQueueOpen(false)}
            aria-label="Close play queue"
          >
            <X size={20} />
          </button>
        </div>
      </div>

      <div className="queue-scroll-wrapper scrollbar-host">
        <div className="queue-content" ref={queueContentRef}>
          {previousCount > 0 && (
            <div className="queue-section">
              <div
                className="queue-section-title"
                style={{
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "space-between",
                  cursor: "pointer",
                  userSelect: "none",
                }}
                onClick={() => setShowHistory(!showHistory)}
              >
                <div
                  style={{ display: "flex", alignItems: "center", gap: "8px" }}
                >
                  {showHistory ? (
                    <ChevronDown size={14} />
                  ) : (
                    <ChevronRight size={14} />
                  )}
                  <span>Previously Played</span>
                </div>
                <button
                  type="button"
                  className="icon-btn--sm"
                  onClick={(e) => {
                    e.stopPropagation();
                    handleClearHistory();
                  }}
                  title="Clear history"
                  aria-label="Clear history"
                >
                  <Trash2 size={14} />
                </button>
              </div>

              {showHistory && (
                <div
                  className="queue-list"
                  ref={previousListRef}
                  style={{
                    opacity: 0.6,
                    position: "relative",
                    height: `${previousVirtualizer.getTotalSize()}px`,
                  }}
                >
                  {previousVirtualItems.map((virtualRow) => {
                    const i = virtualRow.index;
                    const track = tracks[i];
                    if (!track) return null;
                    return (
                      <div
                        key={`prev-${track.id}-${i}`}
                        style={{
                          position: "absolute",
                          top: `${virtualRow.start - previousScrollMargin}px`,
                          left: 0,
                          width: "100%",
                          height: `${virtualRow.size}px`,
                        }}
                      >
                        <QueueItemRow
                          track={track}
                          loadArtworkPaused={previousVirtualizer.isScrolling}
                          onDoubleClick={() => handlePlay(i)}
                          onPlayClick={(e) => {
                            e.stopPropagation();
                            handlePlay(i);
                          }}
                        />
                      </div>
                    );
                  })}
                </div>
              )}
            </div>
          )}

          {currentTrack && (
            <div className="queue-section">
              <h3 className="queue-section-title">Now Playing</h3>
              <div className="queue-list">
                <QueueItemRow
                  track={currentTrack}
                  isActive={true}
                  isPlaying={isPlaying}
                  onDoubleClick={() => handlePlay(currentIndex!)}
                  onPlayClick={(e) => {
                    e.stopPropagation();
                    handlePlay(currentIndex!);
                  }}
                />
              </div>
            </div>
          )}

          <div className="queue-section">
            <div
              className="queue-section-title"
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
              }}
            >
              <span>Up Next</span>
              {upNextCount > 0 && (
                <button
                  type="button"
                  className="icon-btn--sm"
                  onClick={handleClearUpNext}
                  title="Clear up next"
                  aria-label="Clear up next"
                >
                  <Trash2 size={14} />
                </button>
              )}
            </div>

            {upNextCount === 0 ? (
              <div className="empty-state">
                <p>Queue is empty</p>
              </div>
            ) : (
              <DndContext
                sensors={sensors}
                collisionDetection={closestCenter}
                onDragEnd={handleDragEnd}
                autoScroll={false}
              >
                <SortableContext
                  items={sortableItems}
                  strategy={verticalListSortingStrategy}
                >
                  <div
                    className="queue-list"
                    ref={upNextListRef}
                    style={{
                      position: "relative",
                      height: `${upNextVirtualizer.getTotalSize()}px`,
                    }}
                  >
                    {upNextVirtualItems.map((virtualRow) => {
                      const actualIdx = upNextStart + virtualRow.index;
                      const track = tracks[actualIdx];
                      if (!track) return null;
                      const id = `${track.id}-${actualIdx}`;

                      return (
                        <VirtualSortableQueueItemRow
                          key={id}
                          id={id}
                          track={track}
                          loadArtworkPaused={upNextVirtualizer.isScrolling}
                          virtualStart={virtualRow.start}
                          virtualSize={virtualRow.size}
                          scrollMargin={scrollMargin}
                          onDoubleClick={() => handlePlay(actualIdx)}
                          onPlayClick={(e) => {
                            e.stopPropagation();
                            handlePlay(actualIdx);
                          }}
                          onRemove={(e) => handleRemove(e, entryIds[actualIdx])}
                          showDragHandle={true}
                        />
                      );
                    })}
                  </div>
                </SortableContext>
              </DndContext>
            )}
          </div>
        </div>
        <CustomScrollbar scrollRef={queueContentRef} />
      </div>
      {confirmQueueClear && (
        <ConfirmDialog
          title="Clear the queue?"
          description="This removes all previously played and upcoming tracks from the queue, keeping only the current track playing. This cannot be undone."
          confirmLabel="Clear queue"
          onConfirm={confirmClearAll}
          onCancel={() => setConfirmQueueClear(false)}
        />
      )}
      {confirmHistoryClear && (
        <ConfirmDialog
          title="Clear queue history?"
          description="This clears only the playback queue's past tracks. Persistent Recently Played and Top Artists data remains."
          confirmLabel="Clear queue history"
          onConfirm={confirmClearHistory}
          onCancel={() => setConfirmHistoryClear(false)}
        />
      )}
    </aside>
  );
}
