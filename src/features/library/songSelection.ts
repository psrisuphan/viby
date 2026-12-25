import type { Platform } from "../../shared/utils/platform";

export interface SelectionModifiers {
  shiftKey: boolean;
  ctrlKey: boolean;
  metaKey: boolean;
  altKey: boolean;
}

/** How a click or key press changes the current selection. */
export type SelectionMode = "replace" | "toggle" | "range" | "add-range";

export type SongRowKeyAction =
  | { type: "move"; index: number; extend: boolean }
  | { type: "play" }
  | { type: "toggle" }
  | { type: "remove" }
  | { type: "reorder"; delta: -1 | 1 };

/** Cmd on macOS (Ctrl+click opens the context menu there), Ctrl elsewhere. */
function hasPlatformModifier(
  modifiers: SelectionModifiers,
  platform: Platform,
): boolean {
  return platform === "macos" ? modifiers.metaKey : modifiers.ctrlKey;
}

export function getClickSelectionMode(
  modifiers: SelectionModifiers,
  platform: Platform,
): SelectionMode {
  const additive = hasPlatformModifier(modifiers, platform);
  if (modifiers.shiftKey) return additive ? "add-range" : "range";
  return additive ? "toggle" : "replace";
}

export function isSelectAllShortcut(
  key: string,
  modifiers: SelectionModifiers,
  platform: Platform,
): boolean {
  return (
    key.toLowerCase() === "a" &&
    hasPlatformModifier(modifiers, platform) &&
    !modifiers.shiftKey &&
    !modifiers.altKey
  );
}

export function getSongRowKeyAction(
  key: string,
  targetIsRow: boolean,
  index: number,
  modifiers: SelectionModifiers,
  { canRemove = false, canReorder = false } = {},
): SongRowKeyAction | null {
  if (!targetIsRow) return null;
  const hasCommandModifier = modifiers.ctrlKey || modifiers.metaKey;
  if (modifiers.altKey) {
    if (!canReorder || hasCommandModifier || modifiers.shiftKey) return null;
    if (key === "ArrowUp") return { type: "reorder", delta: -1 };
    if (key === "ArrowDown") return { type: "reorder", delta: 1 };
    return null;
  }
  if (
    canRemove &&
    (key === "Delete" || key === "Backspace") &&
    !hasCommandModifier &&
    !modifiers.shiftKey
  ) {
    return { type: "remove" };
  }
  if (key === "ArrowDown" && !hasCommandModifier) {
    return { type: "move", index: index + 1, extend: modifiers.shiftKey };
  }
  if (key === "ArrowUp" && !hasCommandModifier) {
    return { type: "move", index: index - 1, extend: modifiers.shiftKey };
  }
  if (key === "Enter" && !hasCommandModifier && !modifiers.shiftKey) {
    return { type: "play" };
  }
  // Plain Space is left alone so it reaches the global play/pause shortcut.
  if (key === " " && hasCommandModifier && !modifiers.shiftKey) {
    return { type: "toggle" };
  }
  return null;
}

export function updateSongSelection<T extends { id: string }>(
  selectedIds: ReadonlySet<string>,
  visibleRows: readonly T[],
  rowId: string,
  anchorId: string | null,
  mode: SelectionMode,
): { selectedIds: Set<string>; anchorId: string } {
  if (mode === "range" || mode === "add-range") {
    const rowIndex = visibleRows.findIndex((row) => row.id === rowId);
    const anchorIndex = visibleRows.findIndex((row) => row.id === anchorId);
    if (rowIndex >= 0 && anchorIndex >= 0 && anchorId !== null) {
      const next = new Set(mode === "add-range" ? selectedIds : []);
      const start = Math.min(anchorIndex, rowIndex);
      const end = Math.max(anchorIndex, rowIndex);
      for (const row of visibleRows.slice(start, end + 1)) next.add(row.id);
      return { selectedIds: next, anchorId };
    }
  }

  if (mode === "replace" || mode === "range") {
    return { selectedIds: new Set([rowId]), anchorId: rowId };
  }
  const next = new Set(selectedIds);
  if (mode === "toggle" && next.has(rowId)) next.delete(rowId);
  else next.add(rowId);
  return { selectedIds: next, anchorId: rowId };
}

export function getSelectedTracksInVisibleOrder<T extends { id: string }>(
  visibleTracks: readonly T[],
  selectedIds: ReadonlySet<string>,
): T[] {
  return visibleTracks.filter((track) => selectedIds.has(track.id));
}
