type FocusOrigin = "keyboard" | "pointer";

const NAVIGATION_KEYS = new Set([
  "Tab",
  "ArrowUp",
  "ArrowDown",
  "ArrowLeft",
  "ArrowRight",
  "Home",
  "End",
  "PageUp",
  "PageDown",
]);

export interface InputModalityTracker {
  /** Whether the user moved focus to this element with the keyboard. */
  isKeyboardFocused: (element: Element) => boolean;
  dispose: () => void;
}

/**
 * Remembers how each element received focus. `:focus-visible` is not enough: engines also apply
 * it after a programmatic focus or once any key was pressed on a mouse-focused control.
 */
export function trackInputModality(): InputModalityTracker {
  const origins = new WeakMap<Element, FocusOrigin>();
  let modality: FocusOrigin = "pointer";
  let isMovingFocus = true;

  const handlePointerDown = () => {
    modality = "pointer";
    isMovingFocus = true;
    // WebKit does not focus a clicked button, so the control reached earlier can keep focus.
    if (document.activeElement) origins.set(document.activeElement, "pointer");
  };
  const handleKeyDown = (event: KeyboardEvent) => {
    // Alt+Tab stays a navigation key: on macOS, Option+Tab is how WebKit reaches buttons.
    isMovingFocus =
      NAVIGATION_KEYS.has(event.key) &&
      !event.ctrlKey &&
      !event.metaKey &&
      (!event.altKey || event.key === "Tab");
    if (isMovingFocus) modality = "keyboard";
  };
  const handleFocusIn = (event: FocusEvent) => {
    if (!(event.target instanceof Element)) return;
    // Focus restored by code, e.g. after Escape closed a dialog, keeps its earlier origin.
    if (isMovingFocus || !origins.has(event.target))
      origins.set(event.target, modality);
  };

  window.addEventListener("pointerdown", handlePointerDown, true);
  window.addEventListener("keydown", handleKeyDown, true);
  window.addEventListener("focusin", handleFocusIn, true);

  return {
    isKeyboardFocused: (element) => origins.get(element) === "keyboard",
    dispose: () => {
      window.removeEventListener("pointerdown", handlePointerDown, true);
      window.removeEventListener("keydown", handleKeyDown, true);
      window.removeEventListener("focusin", handleFocusIn, true);
    },
  };
}
