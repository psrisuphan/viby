import {
  type CSSProperties,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";

const OFFSCREEN_MENU_STYLE: CSSProperties = {
  position: "fixed",
  top: -9999,
  left: -9999,
  pointerEvents: "none",
  zIndex: 9999,
};

export interface UseAnchoredMenuOptions {
  open: boolean;
  onClose: () => void;
  placement?: "left" | "right";
  gap?: number;
  gutter?: number;
  matchTriggerWidth?: boolean;
}

export function useAnchoredMenu({
  open,
  onClose,
  placement = "left",
  gap = 6,
  gutter = 0,
  matchTriggerWidth = false,
}: UseAnchoredMenuOptions) {
  const rootRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const [menuStyle, setMenuStyle] =
    useState<CSSProperties>(OFFSCREEN_MENU_STYLE);

  useLayoutEffect(() => {
    if (!open || !triggerRef.current || !menuRef.current) {
      setMenuStyle(OFFSCREEN_MENU_STYLE);
      return;
    }

    const updatePosition = () => {
      if (!triggerRef.current || !menuRef.current) return;
      const triggerRect = triggerRef.current.getBoundingClientRect();
      const menuRect = menuRef.current.getBoundingClientRect();
      const spaceBelow = window.innerHeight - triggerRect.bottom;
      const spaceAbove = triggerRect.top;
      const openUp =
        spaceBelow < menuRect.height + gap && spaceAbove > spaceBelow;
      const rawTop = openUp
        ? triggerRect.top - menuRect.height - gap
        : triggerRect.bottom + gap;
      const top = placement === "right" ? Math.max(gutter, rawTop) : rawTop;
      const left =
        placement === "right"
          ? Math.min(
              window.innerWidth - menuRect.width - gutter,
              Math.max(gutter, triggerRect.right - menuRect.width),
            )
          : Math.min(
              triggerRect.left,
              Math.max(0, window.innerWidth - menuRect.width),
            );

      setMenuStyle({
        position: "fixed",
        top,
        left,
        ...(matchTriggerWidth ? { width: triggerRect.width } : {}),
        pointerEvents: "auto",
        zIndex: 9999,
      });
    };

    updatePosition();
    const mutationObserver = new MutationObserver(updatePosition);
    if (menuRef.current) {
      mutationObserver.observe(menuRef.current, {
        childList: true,
        subtree: true,
        characterData: true,
      });
    }
    window.addEventListener("resize", updatePosition);
    window.addEventListener("scroll", updatePosition, true);
    return () => {
      mutationObserver.disconnect();
      window.removeEventListener("resize", updatePosition);
      window.removeEventListener("scroll", updatePosition, true);
    };
  }, [open, placement, gap, gutter, matchTriggerWidth]);

  useEffect(() => {
    if (!open) return;
    const handlePointerDown = (event: PointerEvent) => {
      const clickedRoot = rootRef.current?.contains(event.target as Node);
      const clickedMenu = menuRef.current?.contains(event.target as Node);
      if (!clickedRoot && !clickedMenu) onClose();
    };
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        onClose();
      }
    };
    document.addEventListener("pointerdown", handlePointerDown);
    document.addEventListener("keydown", handleKeyDown);
    return () => {
      document.removeEventListener("pointerdown", handlePointerDown);
      document.removeEventListener("keydown", handleKeyDown);
    };
  }, [open, onClose]);

  return { rootRef, triggerRef, menuRef, menuStyle };
}
