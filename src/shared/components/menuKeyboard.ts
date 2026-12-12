import type { KeyboardEvent } from "react";

export interface ContextMenuAnchor {
  x: number;
  y: number;
  returnFocusTo: HTMLElement;
}

export function getKeyboardContextMenuAnchor(
  event: KeyboardEvent<HTMLElement>,
): ContextMenuAnchor | null {
  if (
    event.key !== "ContextMenu" &&
    event.key !== "Apps" &&
    !(event.key === "F10" && event.shiftKey)
  ) {
    return null;
  }

  event.preventDefault();
  const opener = event.currentTarget;
  const { left, bottom } = opener.getBoundingClientRect();
  return { x: left, y: bottom, returnFocusTo: opener };
}

export function handleMenuNavigation(
  event: Pick<KeyboardEvent, "key" | "preventDefault">,
  currentIndex: number,
  itemCount: number,
  focusItem: (index: number) => void,
): void {
  let nextIndex: number;
  switch (event.key) {
    case "ArrowDown":
      nextIndex = currentIndex + 1;
      break;
    case "ArrowUp":
      nextIndex = currentIndex - 1;
      break;
    case "Home":
      nextIndex = 0;
      break;
    case "End":
      nextIndex = itemCount - 1;
      break;
    default:
      return;
  }

  event.preventDefault();
  if (itemCount > 0) {
    focusItem((nextIndex + itemCount) % itemCount);
  }
}
