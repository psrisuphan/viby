import { ArrowUpToLine, ListPlus, Play } from "lucide-react";
import type { ContextMenuItem } from "../../shared/components/ContextMenu";
import { usePlayerStore } from "./playerStore";
import { useQueueStore } from "./queueStore";

interface QueueActions {
  play: () => void;
  playNext: () => void;
  addToQueue: () => void;
}

export function useQueueActions() {
  // Pausing keeps the loaded track. The queue is already in playback order,
  // including shuffle, and repeat does not create additional entries.
  const canPlayNext = usePlayerStore((s) => s.currentTrack !== null);
  const hasUpcoming = useQueueStore(
    ({ currentIndex, tracks }) =>
      currentIndex !== null &&
      currentIndex >= 0 &&
      currentIndex + 1 < tracks.length,
  );
  const canAddToQueue = canPlayNext && hasUpcoming;

  function menuItems(actions: QueueActions, count?: number): ContextMenuItem[] {
    const items: ContextMenuItem[] = [
      {
        label: count ? `Play ${count} Songs` : "Play",
        icon: <Play size={14} />,
        onClick: actions.play,
      },
    ];
    if (canPlayNext)
      items.push({
        label: count ? `Play ${count} Songs Next` : "Play Next",
        icon: <ArrowUpToLine size={14} />,
        onClick: actions.playNext,
      });
    if (canAddToQueue)
      items.push({
        label: count ? `Add ${count} Songs to Queue` : "Add to Queue",
        icon: <ListPlus size={14} />,
        onClick: actions.addToQueue,
      });
    return items;
  }

  return { menuItems };
}
